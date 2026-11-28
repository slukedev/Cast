//! Cast Streaming (mirroring) transport for live casts, with automatic fallback to HLS.
//!
//! A stream prepared with [`Transport::CastStreaming`] launches the mirroring receiver, negotiates
//! H.264 (and Opus audio) over the webrtc namespace and sends encrypted RTP over UDP. If the
//! device refuses the app or the offer, the same [`CastStream`] switches to the HLS pipeline on
//! the Default Media Receiver without the caller doing anything: video samples keep their format,
//! only the audio codec changes (see [`StreamAudioCodec`]).

use std::{net::Ipv4Addr, sync::Arc, sync::Weak, time::Duration};

use cast_session::{
    Backoff, MirrorConfig, MirrorError, MirrorSession, SessionConfig, SessionError, SessionState,
};
use cast_streaming::{
    AudioCodec, AudioFrame, AudioOffer, SendStatus, VideoFrame, VideoOffer, h264::AnnexBConverter,
};
use fmp4::{AudioConfig, LiveSegmenter, Muxer, SegmenterConfig, VideoConfig};
use media_server::{MediaServer, ServerConfig};
use tokio::{sync::mpsc, task::AbortHandle};

use super::{
    AudioPrefs, CastStream, HlsPump, Inner, Local, Pushed, local_ip_towards, media_err, pin_policy,
    supervise_pump,
};
use crate::{
    discovery::{CastEngine, parse_host},
    error::CastError,
    model::{
        AudioParams, CastDevice, CastState, EncodedSample, FailureReason, LatencyProfile,
        StateListener, VideoParams,
    },
    runtime,
};

/// Requested transport is HLS and stays HLS.
pub(super) const HLS: u8 = 0;
/// Cast Streaming is active.
pub(super) const STREAMING: u8 = 1;
/// Cast Streaming was requested and the stream fell back to HLS.
pub(super) const FELL_BACK: u8 = 2;

const AUDIO_SAMPLE_RATE: u32 = 48_000;
const AUDIO_BITRATE: u32 = 128_000;

/// How media reaches the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Transport {
    /// Cast Streaming (what Chrome uses for tab and desktop mirroring): receiver `0F5096E8`,
    /// encrypted RTP over UDP, a few hundred milliseconds of delay.
    CastStreaming,
    /// HLS fragments over HTTP on the Default Media Receiver: works everywhere, three to six
    /// seconds of delay.
    Hls,
}

/// Audio format a stream expects right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum StreamAudioCodec {
    /// One Opus packet per sample, 48 kHz, 20 ms frames recommended. Used by Cast Streaming.
    Opus,
    /// AAC-LC access units. Used by HLS.
    AacLc,
}

/// Tuning for Cast Streaming.
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct StreamingOptions {
    /// Frame rate the encoder runs at, 1 to 120.
    pub fps: u32,
    /// Peak video bitrate in bits per second.
    pub max_bitrate: u32,
    /// Playout buffer the receiver starts with, milliseconds (50 to 1000). 250 is a good start.
    pub target_delay_ms: u32,
    /// Let the sender adapt the playout delay to network conditions.
    pub adaptive_delay: bool,
}

/// Live numbers of a Cast Streaming session.
#[derive(Debug, Clone, uniffi::Record)]
pub struct StreamingStats {
    /// Video frames queued for sending.
    pub frames_sent: u64,
    /// Video frames the receiver acknowledged.
    pub frames_acked: u64,
    /// Video frames dropped before sending.
    pub frames_dropped: u64,
    /// Packets sent, retransmissions included.
    pub packets_sent: u64,
    /// Retransmitted packets.
    pub packets_retransmitted: u64,
    /// Packets the receiver reported missing.
    pub nack_packets: u64,
    /// Video frames sent but not yet acknowledged.
    pub in_flight_frames: u32,
    /// Round trip time to the receiver in milliseconds, when measured.
    pub rtt_ms: Option<f64>,
    /// 95th percentile of the time from sending a frame to its acknowledgement, milliseconds.
    pub ack_p95_ms: Option<f64>,
    /// Playout delay the receiver applies, milliseconds.
    pub receiver_delay_ms: u32,
}

struct Setup {
    host: Ipv4Addr,
    port: u16,
    bind: Ipv4Addr,
    policy: cast_session::PinPolicy,
    video: VideoParams,
    audio: Option<AudioParams>,
    options: StreamingOptions,
    profile: LatencyProfile,
    converter: AnnexBConverter,
}

fn validate(options: &StreamingOptions) -> Result<(), CastError> {
    let bad = |m: &str| CastError::Media { message: m.into() };
    if !(1..=120).contains(&options.fps) {
        return Err(bad("fps must be 1 to 120"));
    }
    if !(100_000..=100_000_000).contains(&options.max_bitrate) {
        return Err(bad("max bitrate must be 100 kbps to 100 Mbps"));
    }
    if !(50..=1000).contains(&options.target_delay_ms) {
        return Err(bad("target delay must be 50 to 1000 ms"));
    }
    Ok(())
}

#[uniffi::export]
impl CastEngine {
    /// Prepares a live screen cast over `transport`.
    ///
    /// With [`Transport::Hls`] this is `prepare_live_cast_tuned`. With
    /// [`Transport::CastStreaming`] the core launches the mirroring receiver and negotiates in the
    /// background, discarding samples until it is ready, then asks for a keyframe
    /// (`take_keyframe_request`). If the device does not accept mirroring (launch refused, offer
    /// rejected, no answer) the stream falls back to HLS by itself; `CastStream::transport` then
    /// reports `Hls`. Connection failures (unreachable, TLS, pin mismatch) do not fall back.
    ///
    /// Samples: video is `AVCC` H.264 with 4 byte length prefixes exactly as for HLS, no B-frames.
    /// Audio must be pushed with `push_audio_tagged` using the codec `audio_codec()` reports.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_live_cast_with_transport(
        &self,
        device: CastDevice,
        video: VideoParams,
        audio: Option<AudioParams>,
        pin: Option<Vec<u8>>,
        transport: Transport,
        options: StreamingOptions,
        profile: LatencyProfile,
        listener: Arc<dyn StateListener>,
    ) -> Result<Arc<CastStream>, CastError> {
        if transport == Transport::Hls {
            return self.prepare_live_cast_tuned(device, video, audio, pin, profile, listener);
        }
        Self::prepare_streaming(
            device,
            video,
            audio,
            pin,
            options,
            profile,
            listener,
            reconnect_policy(),
        )
    }
}

impl CastEngine {
    #[allow(clippy::too_many_arguments)]
    fn prepare_streaming(
        device: CastDevice,
        video: VideoParams,
        audio: Option<AudioParams>,
        pin: Option<Vec<u8>>,
        options: StreamingOptions,
        profile: LatencyProfile,
        listener: Arc<dyn StateListener>,
        reconnect: Reconnect,
    ) -> Result<Arc<CastStream>, CastError> {
        validate(&options)?;
        let host = parse_host(&device)?;
        let policy = pin_policy(pin)?;
        let bind = local_ip_towards(host)?;
        let converter = AnnexBConverter::new(&video.sps, &video.pps, 4).map_err(media_err)?;
        let rt = runtime::handle()?;

        let (tx, rx) = mpsc::channel::<Pushed>(super::QUEUE_DEPTH);
        let queued_bytes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let stream = Arc::new(CastStream {
            inner: std::sync::Mutex::new(Inner {
                session: None,
                mirror: None,
                server: None,
                tasks: Vec::new(),
                stopped: false,
                audio: AudioPrefs::default(),
            }),
            samples: Some(tx),
            dropped: std::sync::atomic::AtomicU64::new(0),
            queued_bytes: queued_bytes.clone(),
            awaiting_keyframe: std::sync::atomic::AtomicBool::new(true),
            keyframe_requested: std::sync::atomic::AtomicBool::new(false),
            local: std::sync::OnceLock::new(),
            route_changed: Arc::new(tokio::sync::Notify::new()),
            last_stall_reload: std::sync::Mutex::new(None),
            transport: std::sync::atomic::AtomicU8::new(STREAMING),
        });
        let setup = Setup {
            host,
            port: device.port,
            bind,
            policy,
            video,
            audio,
            options,
            profile,
            converter,
        };
        let weak = Arc::downgrade(&stream);
        let pump_listener = listener.clone();
        let pump = rt.spawn(run(weak, rx, queued_bytes, pump_listener, setup, reconnect));
        let supervisor = rt.spawn(supervise_pump(pump, listener, Arc::downgrade(&stream)));
        stream.lock().tasks.push(supervisor.abort_handle());
        Ok(stream)
    }
}

#[uniffi::export]
impl CastStream {
    /// The transport carrying media right now. A stream prepared for Cast Streaming reports
    /// `CastStreaming` while negotiating and after success, and `Hls` once it fell back.
    pub fn transport(&self) -> Transport {
        match self.transport.load(std::sync::atomic::Ordering::SeqCst) {
            STREAMING => Transport::CastStreaming,
            _ => Transport::Hls,
        }
    }

    /// The audio codec `push_audio_tagged` accepts right now. It can change from `Opus` to
    /// `AacLc` once, when the stream falls back to HLS.
    pub fn audio_codec(&self) -> StreamAudioCodec {
        if self.transport.load(std::sync::atomic::Ordering::SeqCst) == STREAMING {
            StreamAudioCodec::Opus
        } else {
            StreamAudioCodec::AacLc
        }
    }

    /// Queues an audio sample encoded with `codec`. Returns false, without counting a drop, when
    /// `codec` is not the one the stream wants right now (for example an Opus packet that was
    /// in flight when the stream fell back to HLS). Preferred over `push_audio` for streams
    /// prepared with `prepare_live_cast_with_transport`.
    pub fn push_audio_tagged(
        &self,
        codec: StreamAudioCodec,
        sample: EncodedSample,
    ) -> Result<bool, CastError> {
        if codec != self.audio_codec() {
            return Ok(false);
        }
        self.push(sample, false)
    }

    /// Counters of the Cast Streaming session, `None` while negotiating, after a fallback and
    /// for HLS streams.
    pub fn streaming_stats(&self) -> Option<StreamingStats> {
        let mirror = self.mirror()?;
        let s = mirror.stats();
        let v = s.video?;
        Some(StreamingStats {
            frames_sent: v.frames_sent,
            frames_acked: v.frames_acked,
            frames_dropped: v.frames_dropped,
            packets_sent: v.packets_sent,
            packets_retransmitted: v.packets_retransmitted,
            nack_packets: v.nack_packets,
            in_flight_frames: u32::try_from(v.in_flight).unwrap_or(u32::MAX),
            rtt_ms: v.rtt_ms,
            ack_p95_ms: s.ack_p95_ms,
            receiver_delay_ms: u32::from(v.receiver_delay_ms),
        })
    }
}

/// Reports session states to the listener. A terminal error is left to `run`, which decides
/// between reconnecting, falling back and failing.
fn forward_mirror(
    session: &Arc<MirrorSession>,
    listener: Arc<dyn StateListener>,
) -> Option<AbortHandle> {
    let mut rx = session.subscribe();
    let fingerprint = session.fingerprint();
    let rt = runtime::try_handle()?;
    Some(
        rt.spawn(async move {
            let l = listener.clone();
            runtime::deliver(move || l.certificate_seen(fingerprint.to_vec()));
            loop {
                let state = rx.borrow_and_update().clone();
                if matches!(state, SessionState::Error(_)) {
                    return;
                }
                let terminal = state.is_terminal();
                let l = listener.clone();
                runtime::deliver(move || l.state_changed(CastState::from(state)));
                if terminal || rx.changed().await.is_err() {
                    return;
                }
            }
        })
        .abort_handle(),
    )
}

fn emit(listener: &Arc<dyn StateListener>, state: CastState) {
    let l = listener.clone();
    runtime::deliver(move || l.state_changed(state));
}

/// What a mirror session does when its connection drops.
#[derive(Clone, Copy)]
pub(super) struct Reconnect {
    /// Jittered, doubling delays between attempts. When they run out the stream falls back to HLS.
    backoff: Backoff,
    /// A session that played this long before it dropped starts the retry count over.
    stable_after: Duration,
}

pub(super) fn reconnect_policy() -> Reconnect {
    Reconnect {
        backoff: Backoff {
            base: Duration::from_secs(1),
            max: Duration::from_secs(8),
            max_attempts: 4,
        },
        stable_after: Duration::from_secs(30),
    }
}

fn stream_stopped(weak: &Weak<CastStream>) -> bool {
    weak.upgrade().is_none_or(|stream| stream.lock().stopped)
}

fn discard(item: &Pushed, queued_bytes: &std::sync::atomic::AtomicUsize) {
    queued_bytes.fetch_sub(item.len(), std::sync::atomic::Ordering::Relaxed);
}

/// Waits for `duration` while throwing queued samples away. False when the stream is gone.
async fn idle(
    weak: &Weak<CastStream>,
    rx: &mut mpsc::Receiver<Pushed>,
    queued_bytes: &std::sync::atomic::AtomicUsize,
    duration: Duration,
) -> bool {
    let deadline = tokio::time::Instant::now() + duration;
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(deadline) => return !stream_stopped(weak),
            item = rx.recv() => match item {
                Some(item) => discard(&item, queued_bytes),
                None => return false,
            },
        }
    }
}

/// Starts a session while discarding samples that arrive meanwhile. `None`: the stream is gone.
async fn start_session(
    rx: &mut mpsc::Receiver<Pushed>,
    queued_bytes: &std::sync::atomic::AtomicUsize,
    config: MirrorConfig,
) -> Option<Result<MirrorSession, MirrorError>> {
    let start = MirrorSession::start(config);
    tokio::pin!(start);
    loop {
        tokio::select! {
            result = &mut start => return Some(result),
            item = rx.recv() => match item {
                Some(item) => discard(&item, queued_bytes),
                None => return None,
            },
        }
    }
}

fn mirror_config(setup: &Setup) -> MirrorConfig {
    let mut config = MirrorConfig::new(
        setup.host,
        setup.port,
        setup.bind,
        VideoOffer {
            width: u32::from(setup.video.width),
            height: u32::from(setup.video.height),
            fps: setup.options.fps,
            max_bitrate: setup.options.max_bitrate,
        },
    );
    config.pin = setup.policy;
    config.target_delay_ms = u16::try_from(setup.options.target_delay_ms).unwrap_or(200);
    config.adaptive_delay = setup.options.adaptive_delay;
    config.audio = setup.audio.as_ref().map(|a| AudioOffer {
        codec: AudioCodec::Opus,
        channels: a.channels.clamp(1, 2),
        sample_rate: AUDIO_SAMPLE_RATE,
        bitrate: AUDIO_BITRATE,
    });
    config
}

/// How one connected session ended.
enum Ended {
    /// The stream was stopped or dropped.
    Gone,
    /// The session ended cleanly (stopped by us, or the receiver app closed).
    Stopped,
    /// The session failed. `stable` is true when it had been playing for a while first.
    Failed { error: SessionError, stable: bool },
    /// The network route to the device changed.
    Rerouted,
}

/// Forwards samples to `session` until it ends.
async fn pump(
    weak: &Weak<CastStream>,
    rx: &mut mpsc::Receiver<Pushed>,
    queued_bytes: &std::sync::atomic::AtomicUsize,
    session: &Arc<MirrorSession>,
    setup: &Setup,
    route_changed: &Arc<tokio::sync::Notify>,
    stable_after: Duration,
) -> Ended {
    use std::sync::atomic::Ordering;
    let audio_enabled = session.audio_codec().is_some();
    let mut state = session.subscribe();
    let mut playing_since: Option<tokio::time::Instant> = None;
    loop {
        tokio::select! {
            changed = state.changed() => {
                let current = state.borrow_and_update().clone();
                if current == SessionState::Playing {
                    playing_since.get_or_insert_with(tokio::time::Instant::now);
                }
                match current {
                    SessionState::Stopped => return Ended::Stopped,
                    SessionState::Error(error) => {
                        let stable = playing_since.is_some_and(|at| at.elapsed() >= stable_after);
                        return Ended::Failed { error, stable };
                    }
                    _ if changed.is_err() => return Ended::Gone,
                    _ => {}
                }
            }
            () = route_changed.notified() => {
                if super::route_to(setup.host).is_some_and(|ip| ip != setup.bind) {
                    return Ended::Rerouted;
                }
            }
            item = rx.recv() => {
                let Some(item) = item else { return Ended::Gone };
                discard(&item, queued_bytes);
                match item {
                    Pushed::Video(sample) => match setup.converter.convert(&sample.data, sample.is_keyframe) {
                        Ok(annex_b) => {
                            let status = session.send_video(VideoFrame {
                                annex_b,
                                key: sample.is_keyframe,
                                pts_us: sample.pts_us,
                            });
                            if status == SendStatus::Closed {
                                tracing::debug!("the streaming session is closed");
                            }
                        }
                        Err(e) => tracing::warn!("dropping a malformed video sample: {e}"),
                    },
                    Pushed::Audio(sample) if audio_enabled => {
                        session.send_audio(AudioFrame {
                            data: sample.data.to_vec(),
                            pts_us: sample.pts_us,
                        });
                    }
                    Pushed::Audio(_) => {}
                }
                if session.take_keyframe_request()
                    && let Some(stream) = weak.upgrade()
                {
                    stream.keyframe_requested.store(true, Ordering::SeqCst);
                }
            }
        }
    }
}

/// Runs a Cast Streaming stream: connect, pump samples, and on a dropped connection reconnect
/// with backoff. After the retries are used up, or when the device refuses mirroring, the stream
/// falls back to HLS. `reconnect` is the retry schedule (see [`reconnect_policy`]).
#[allow(clippy::too_many_lines)]
async fn run(
    weak: Weak<CastStream>,
    mut rx: mpsc::Receiver<Pushed>,
    queued_bytes: Arc<std::sync::atomic::AtomicUsize>,
    listener: Arc<dyn StateListener>,
    mut setup: Setup,
    reconnect: Reconnect,
) {
    use std::sync::atomic::Ordering;
    let mut failures = 0u32;
    let mut connected_before = false;
    loop {
        emit(&listener, CastState::Connecting { attempt: failures });
        emit(&listener, CastState::Launching);
        let Some(started) = start_session(&mut rx, &queued_bytes, mirror_config(&setup)).await
        else {
            return;
        };
        let session = match started {
            Ok(session) => Arc::new(session),
            Err(e) => {
                tracing::info!("mirroring unavailable: {e}");
                let retry =
                    connected_before && matches!(&e, MirrorError::Session(s) if s.is_retryable());
                if e.can_fall_back() {
                    return fall_back(weak, rx, queued_bytes, listener, setup).await;
                }
                if !retry {
                    emit(
                        &listener,
                        CastState::from(SessionState::Error(e.into_session_error())),
                    );
                    return;
                }
                failures += 1;
                match reconnect
                    .backoff
                    .delay_jittered(failures, rand::random_range(0.0..1.0))
                {
                    Some(delay) => {
                        if !idle(&weak, &mut rx, &queued_bytes, delay).await {
                            return;
                        }
                        continue;
                    }
                    None => return fall_back(weak, rx, queued_bytes, listener, setup).await,
                }
            }
        };

        connected_before = true;
        setup.policy = cast_session::PinPolicy::Pinned(session.fingerprint());
        let attached = weak.upgrade().and_then(|stream| {
            let audio = {
                let mut inner = stream.lock();
                if inner.stopped {
                    return None;
                }
                inner.mirror = Some(session.clone());
                let forwarder = forward_mirror(&session, listener.clone());
                inner.tasks.extend(forwarder.clone());
                (inner.audio, forwarder)
            };
            let (audio, forwarder) = audio;
            stream.awaiting_keyframe.store(true, Ordering::SeqCst);
            stream.keyframe_requested.store(true, Ordering::SeqCst);
            Some((audio, forwarder, stream.route_changed.clone()))
        });
        let Some((audio, forwarder, route_changed)) = attached else {
            session.stop().await;
            return;
        };
        if let Some(rt) = runtime::try_handle() {
            let m = session.clone();
            rt.spawn(async move {
                if let Some(level) = audio.volume {
                    m.set_volume(level).await;
                }
                if let Some(muted) = audio.muted {
                    m.set_muted(muted).await;
                }
            });
        }

        let ended = pump(
            &weak,
            &mut rx,
            &queued_bytes,
            &session,
            &setup,
            &route_changed,
            reconnect.stable_after,
        )
        .await;
        if let Some(stream) = weak.upgrade() {
            stream.lock().mirror = None;
            stream.awaiting_keyframe.store(true, Ordering::SeqCst);
        }
        match ended {
            Ended::Gone => {
                session.request_stop();
                return;
            }
            Ended::Stopped => return,
            Ended::Rerouted => {
                if let Some(forwarder) = forwarder {
                    forwarder.abort();
                }
                if let Some(bind) = super::route_to(setup.host) {
                    setup.bind = bind;
                }
                session.request_stop();
                failures = 0;
            }
            Ended::Failed { error, stable } => {
                tracing::info!("mirror session ended: {error}");
                if !error.is_retryable() {
                    emit(&listener, CastState::from(SessionState::Error(error)));
                    return;
                }
                if stable {
                    failures = 0;
                }
                failures += 1;
                let Some(delay) = reconnect
                    .backoff
                    .delay_jittered(failures, rand::random_range(0.0..1.0))
                else {
                    return fall_back(weak, rx, queued_bytes, listener, setup).await;
                };
                emit(&listener, CastState::Connecting { attempt: failures });
                if !idle(&weak, &mut rx, &queued_bytes, delay).await {
                    return;
                }
            }
        }
    }
}

/// Switches `stream` to the HLS pipeline after mirroring was refused.
async fn fall_back(
    weak: Weak<CastStream>,
    mut rx: mpsc::Receiver<Pushed>,
    queued_bytes: Arc<std::sync::atomic::AtomicUsize>,
    listener: Arc<dyn StateListener>,
    setup: Setup,
) {
    use std::sync::atomic::Ordering;
    let failed = |detail: String| {
        emit(
            &listener,
            CastState::Failed {
                reason: FailureReason::Playback,
                detail,
            },
        );
    };
    let Some(stream) = weak.upgrade() else { return };
    let host = setup.host;
    let bind = setup.bind;
    let muxer = Muxer::new(
        VideoConfig {
            width: setup.video.width,
            height: setup.video.height,
            sps: setup.video.sps.clone(),
            pps: setup.video.pps.clone(),
        },
        setup.audio.as_ref().map(|a| AudioConfig {
            sample_rate: a.sample_rate,
            channels: a.channels,
        }),
    );
    let muxer = match muxer {
        Ok(m) => m,
        Err(e) => return failed(e.to_string()),
    };
    let segmenter = LiveSegmenter::new(
        muxer,
        SegmenterConfig {
            target_us: setup.profile.segment_us(),
            ..SegmenterConfig::default()
        },
    );
    let server = match MediaServer::start(ServerConfig::for_device(bind, host)).await {
        Ok(s) => s,
        Err(e) => return failed(e.to_string()),
    };
    let store = server.live().clone();
    store.set_init(segmenter.init_segment());
    store.set_start_offset_us(setup.profile.start_offset_us());
    let mut config = SessionConfig::new(
        host,
        setup.port,
        server.url(bind, "index.m3u8"),
        "application/x-mpegURL",
    );
    config.pin = setup.policy;
    {
        let mut inner = stream.lock();
        if inner.stopped {
            let mut server = server;
            server.shutdown();
            return;
        }
        inner.server = Some(server);
    }
    let _ = stream.local.set(Local {
        device: host,
        bind: std::sync::Mutex::new(bind),
        name: "index.m3u8".into(),
        config: ServerConfig::for_device(bind, host),
    });
    if let Some(rt) = runtime::try_handle() {
        stream.spawn_route_monitor(&rt);
    }
    stream.transport.store(FELL_BACK, Ordering::SeqCst);
    stream.awaiting_keyframe.store(true, Ordering::SeqCst);
    stream.keyframe_requested.store(true, Ordering::SeqCst);
    let mut hls = HlsPump {
        segmenter,
        store,
        config,
        listener,
        weak: Arc::downgrade(&stream),
        started: false,
    };
    drop(stream);
    while let Some(item) = rx.recv().await {
        queued_bytes.fetch_sub(item.len(), Ordering::Relaxed);
        hls.handle(item);
    }
}

#[cfg(test)]
mod tests;
