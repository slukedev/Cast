//! One cast: media server, optional live pipeline, Cast session.

use std::{
    net::{Ipv4Addr, UdpSocket},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use cast_session::{MirrorSession, PinPolicy, SessionConfig, SessionHandle, StreamKind};
use fmp4::{AudioConfig, LiveSegmenter, Muxer, Sample, SegmenterConfig, VideoConfig};
use media_server::{MediaServer, ServerConfig, StoredSegment};
use tokio::{
    sync::{Notify, mpsc},
    task::{AbortHandle, JoinHandle},
};

mod mirror;

pub use mirror::{StreamAudioCodec, StreamingOptions, StreamingStats, Transport};

use crate::{
    discovery::{CastEngine, parse_host},
    error::CastError,
    media_url,
    model::{
        AudioParams, CastDevice, CastState, EncodedSample, LatencyProfile, StateListener,
        VideoParams,
    },
    runtime,
};

/// Samples waiting for the segmenter.
const QUEUE_DEPTH: usize = 512;
/// Total bytes waiting for the segmenter. Beyond this, samples are dropped like a full queue.
const QUEUE_BYTES: usize = 64 << 20;
/// Largest single video access unit accepted.
const MAX_VIDEO_SAMPLE: usize = 16 << 20;
/// Largest single audio packet accepted.
const MAX_AUDIO_SAMPLE: usize = 64 << 10;
/// How often the route to the device is checked for a different local address.
const ROUTE_CHECK: Duration = Duration::from_secs(2);

enum Pushed {
    Video(Sample),
    Audio(Sample),
}

impl Pushed {
    fn len(&self) -> usize {
        match self {
            Self::Video(s) | Self::Audio(s) => s.data.len(),
        }
    }
}

struct Inner {
    session: Option<SessionHandle>,
    mirror: Option<Arc<MirrorSession>>,
    server: Option<MediaServer>,
    tasks: Vec<AbortHandle>,
    stopped: bool,
    audio: AudioPrefs,
}

/// Device volume and mute as last requested, so a reconnect can restore them.
#[derive(Default, Clone, Copy)]
struct AudioPrefs {
    volume: Option<f32>,
    muted: Option<bool>,
}

/// What the interface monitor needs to move the server.
struct Local {
    device: Ipv4Addr,
    bind: Mutex<Ipv4Addr>,
    name: String,
    config: ServerConfig,
}

/// A running or preparing cast, live, file or URL.
#[derive(uniffi::Object)]
pub struct CastStream {
    inner: Mutex<Inner>,
    samples: Option<mpsc::Sender<Pushed>>,
    dropped: AtomicU64,
    queued_bytes: Arc<AtomicUsize>,
    awaiting_keyframe: AtomicBool,
    keyframe_requested: AtomicBool,
    local: OnceLock<Local>,
    route_changed: Arc<Notify>,
    last_stall_reload: Mutex<Option<std::time::Instant>>,
    transport: AtomicU8,
}

/// Silence from the receiver after which the stream is reloaded.
const STALL_AFTER: Duration = Duration::from_secs(10);
/// Minimum time between stall reloads.
const STALL_COOLDOWN: Duration = Duration::from_secs(30);

fn local_ip_towards(device: Ipv4Addr) -> Result<Ipv4Addr, CastError> {
    let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(server_err)?;
    probe.connect((device, 8009)).map_err(server_err)?;
    match probe.local_addr().map_err(server_err)?.ip() {
        std::net::IpAddr::V4(ip) => Ok(ip),
        std::net::IpAddr::V6(_) => Err(CastError::Server {
            message: "no IPv4 route to the device".into(),
        }),
    }
}

fn server_err(e: impl std::fmt::Display) -> CastError {
    CastError::Server {
        message: e.to_string(),
    }
}

fn media_err(e: impl std::fmt::Display) -> CastError {
    CastError::Media {
        message: e.to_string(),
    }
}

fn pin_policy(pin: Option<Vec<u8>>) -> Result<PinPolicy, CastError> {
    match pin {
        None => Ok(PinPolicy::TrustOnFirstUse),
        Some(bytes) => <[u8; 32]>::try_from(bytes)
            .map(PinPolicy::Pinned)
            .map_err(|_| CastError::BadPin),
    }
}

/// Starts a server for `device` on the interface that routes to it. Blocks for about a
/// millisecond and must not be called from a runtime thread.
fn start_server(
    bind: Ipv4Addr,
    device: Ipv4Addr,
    live: Option<(
        &Arc<media_server::LiveStore>,
        &Arc<media_server::FileRegistry>,
    )>,
) -> Result<MediaServer, CastError> {
    if tokio::runtime::Handle::try_current().is_ok() {
        return Err(server_err(
            "stream preparation blocks and must run on a caller thread, not a core thread",
        ));
    }
    let rt = runtime::handle()?;
    let config = ServerConfig::for_device(bind, device);
    rt.block_on(async {
        match live {
            Some((live, files)) => {
                MediaServer::start_with(config, live.clone(), files.clone()).await
            }
            None => MediaServer::start(config).await,
        }
    })
    .map_err(server_err)
}

/// Cuts pushed samples into segments and starts the HLS session once the first one exists.
struct HlsPump {
    segmenter: LiveSegmenter,
    store: Arc<media_server::LiveStore>,
    config: SessionConfig,
    listener: Arc<dyn StateListener>,
    weak: std::sync::Weak<CastStream>,
    started: bool,
}

impl HlsPump {
    fn handle(&mut self, item: Pushed) {
        let segment = match item {
            Pushed::Video(s) => self.segmenter.push_video(s).unwrap_or_else(|e| {
                tracing::warn!("segmenter: {e}");
                None
            }),
            Pushed::Audio(s) => {
                self.segmenter.push_audio(s);
                None
            }
        };
        let Some(seg) = segment else { return };
        self.store.push(StoredSegment {
            sequence: seg.sequence,
            duration_us: seg.duration_us,
            data: seg.data,
        });
        if !self.started
            && let Some(stream) = self.weak.upgrade()
        {
            self.started = true;
            let mut inner = stream.lock();
            if inner.stopped {
                return;
            }
            let session = cast_session::spawn(self.config.clone());
            let forwarder = forward_state(&session, self.listener.clone());
            inner.session = Some(session);
            inner.tasks.extend(forwarder);
        }
    }
}

fn forward_state(session: &SessionHandle, listener: Arc<dyn StateListener>) -> Option<AbortHandle> {
    let mut rx = session.subscribe();
    let handle = session.clone();
    let rt = runtime::try_handle()?;
    Some(
        rt.spawn(async move {
            let mut announced_pin = false;
            loop {
                let state = rx.borrow_and_update().clone();
                if !announced_pin && let Some(fp) = handle.fingerprint() {
                    announced_pin = true;
                    let l = listener.clone();
                    runtime::deliver(move || l.certificate_seen(fp.to_vec()));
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

/// Reports a pipeline task that died abnormally, which would otherwise leave the UI showing a
/// cast that can never produce another segment.
async fn supervise_pump(
    pump: JoinHandle<()>,
    listener: Arc<dyn StateListener>,
    stream: std::sync::Weak<CastStream>,
) {
    let abort = pump.abort_handle();
    if let Err(e) = pump.await
        && !e.is_cancelled()
    {
        tracing::error!("media pipeline failed: {e}");
        if let Some(stream) = stream.upgrade() {
            stream.drop_sample(true);
            if let Some(s) = stream.session() {
                s.request_stop();
            }
        }
        abort.abort();
        runtime::deliver(move || {
            listener.state_changed(CastState::Failed {
                reason: crate::model::FailureReason::Protocol,
                detail: "the media pipeline stopped unexpectedly".into(),
            });
        });
    }
}

fn route_to(device: Ipv4Addr) -> Option<Ipv4Addr> {
    local_ip_towards(device).ok()
}

#[uniffi::export]
impl CastEngine {
    /// Prepares a live screen cast: starts the local server and the muxer. The session to the
    /// device starts by itself once the first segment exists, so push samples right after this
    /// returns. `pin` is the fingerprint saved from an earlier `certificate_seen`.
    pub fn prepare_live_cast(
        &self,
        device: CastDevice,
        video: VideoParams,
        audio: Option<AudioParams>,
        pin: Option<Vec<u8>>,
        listener: Arc<dyn StateListener>,
    ) -> Result<Arc<CastStream>, CastError> {
        self.prepare_live_cast_tuned(
            device,
            video,
            audio,
            pin,
            LatencyProfile::Balanced,
            listener,
        )
    }

    /// [`CastEngine::prepare_live_cast`] with a latency profile. See [`LatencyProfile`].
    pub fn prepare_live_cast_tuned(
        &self,
        device: CastDevice,
        video: VideoParams,
        audio: Option<AudioParams>,
        pin: Option<Vec<u8>>,
        profile: LatencyProfile,
        listener: Arc<dyn StateListener>,
    ) -> Result<Arc<CastStream>, CastError> {
        let host = parse_host(&device)?;
        let policy = pin_policy(pin)?;
        let bind = local_ip_towards(host)?;
        let muxer = Muxer::new(
            VideoConfig {
                width: video.width,
                height: video.height,
                sps: video.sps,
                pps: video.pps,
            },
            audio.map(|a| AudioConfig {
                sample_rate: a.sample_rate,
                channels: a.channels,
            }),
        )
        .map_err(media_err)?;
        let segmenter = LiveSegmenter::new(
            muxer,
            SegmenterConfig {
                target_us: profile.segment_us(),
                ..SegmenterConfig::default()
            },
        );

        let rt = runtime::handle()?;
        let server = start_server(bind, host, None)?;
        let store = server.live().clone();
        store.set_init(segmenter.init_segment());
        store.set_start_offset_us(profile.start_offset_us());
        let mut config = SessionConfig::new(
            host,
            device.port,
            server.url(bind, "index.m3u8"),
            "application/x-mpegURL",
        );
        config.pin = policy;

        let (tx, mut rx) = mpsc::channel::<Pushed>(QUEUE_DEPTH);
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        let stream = Arc::new(CastStream {
            inner: Mutex::new(Inner {
                session: None,
                mirror: None,
                server: Some(server),
                tasks: Vec::new(),
                stopped: false,
                audio: AudioPrefs::default(),
            }),
            samples: Some(tx),
            dropped: AtomicU64::new(0),
            queued_bytes: queued_bytes.clone(),
            awaiting_keyframe: AtomicBool::new(false),
            keyframe_requested: AtomicBool::new(false),
            local: OnceLock::from(Local {
                device: host,
                bind: Mutex::new(bind),
                name: "index.m3u8".into(),
                config: ServerConfig::for_device(bind, host),
            }),
            route_changed: Arc::new(Notify::new()),
            last_stall_reload: Mutex::new(None),
            transport: AtomicU8::new(mirror::HLS),
        });

        let mut hls = HlsPump {
            segmenter,
            store,
            config,
            listener: listener.clone(),
            weak: Arc::downgrade(&stream),
            started: false,
        };
        let pump = rt.spawn(async move {
            while let Some(item) = rx.recv().await {
                queued_bytes.fetch_sub(item.len(), Ordering::Relaxed);
                hls.handle(item);
            }
        });
        let supervisor = rt.spawn(supervise_pump(pump, listener, Arc::downgrade(&stream)));
        stream.lock().tasks.push(supervisor.abort_handle());
        stream.spawn_route_monitor(&rt);
        Ok(stream)
    }

    /// Casts a local file. The file is served with range support under an unguessable URL.
    pub fn cast_file(
        &self,
        device: CastDevice,
        path: String,
        content_type: String,
        pin: Option<Vec<u8>>,
        listener: Arc<dyn StateListener>,
    ) -> Result<Arc<CastStream>, CastError> {
        let host = parse_host(&device)?;
        let policy = pin_policy(pin)?;
        let content_type = media_url::content_type_for("http://x/file.mp4", &content_type)?;
        let bind = local_ip_towards(host)?;
        let rt = runtime::handle()?;
        let server = start_server(bind, host, None)?;
        let alias = server
            .files()
            .register(PathBuf::from(path), &content_type)
            .map_err(media_err)?;
        let mut config =
            SessionConfig::new(host, device.port, server.url(bind, &alias), content_type);
        config.pin = policy;
        config.stream_kind = StreamKind::Buffered;
        let _guard = rt.enter();
        let session = cast_session::spawn(config);
        let forwarder = forward_state(&session, listener);
        let stream = Arc::new(CastStream {
            inner: Mutex::new(Inner {
                session: Some(session),
                mirror: None,
                server: Some(server),
                tasks: forwarder.into_iter().collect(),
                stopped: false,
                audio: AudioPrefs::default(),
            }),
            samples: None,
            dropped: AtomicU64::new(0),
            queued_bytes: Arc::new(AtomicUsize::new(0)),
            awaiting_keyframe: AtomicBool::new(false),
            keyframe_requested: AtomicBool::new(false),
            local: OnceLock::from(Local {
                device: host,
                bind: Mutex::new(bind),
                name: alias,
                config: ServerConfig::for_device(bind, host),
            }),
            route_changed: Arc::new(Notify::new()),
            last_stall_reload: Mutex::new(None),
            transport: AtomicU8::new(mirror::HLS),
        });
        stream.spawn_route_monitor(&rt);
        Ok(stream)
    }

    /// Casts a media URL the device fetches itself: no local server, nothing leaves this Mac but
    /// the Cast control traffic. `content_type` may be empty, in which case it is guessed from the
    /// URL's extension. Only absolute `http` and `https` URLs without credentials are accepted.
    pub fn cast_url(
        &self,
        device: CastDevice,
        url: String,
        content_type: String,
        pin: Option<Vec<u8>>,
        listener: Arc<dyn StateListener>,
    ) -> Result<Arc<CastStream>, CastError> {
        let host = parse_host(&device)?;
        let policy = pin_policy(pin)?;
        let url = media_url::validate_url(&url)?;
        let content_type = media_url::content_type_for(&url, &content_type)?;
        let rt = runtime::handle()?;
        let mut config = SessionConfig::new(host, device.port, url, content_type);
        config.pin = policy;
        config.stream_kind = StreamKind::Buffered;
        let _guard = rt.enter();
        let session = cast_session::spawn(config);
        let forwarder = forward_state(&session, listener);
        Ok(Arc::new(CastStream {
            inner: Mutex::new(Inner {
                session: Some(session),
                mirror: None,
                server: None,
                tasks: forwarder.into_iter().collect(),
                stopped: false,
                audio: AudioPrefs::default(),
            }),
            samples: None,
            dropped: AtomicU64::new(0),
            queued_bytes: Arc::new(AtomicUsize::new(0)),
            awaiting_keyframe: AtomicBool::new(false),
            keyframe_requested: AtomicBool::new(false),
            local: OnceLock::new(),
            route_changed: Arc::new(Notify::new()),
            last_stall_reload: Mutex::new(None),
            transport: AtomicU8::new(mirror::HLS),
        }))
    }
}

impl CastStream {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn session(&self) -> Option<SessionHandle> {
        self.lock().session.clone()
    }

    fn mirror(&self) -> Option<Arc<MirrorSession>> {
        self.lock().mirror.clone()
    }

    fn drop_sample(&self, video: bool) -> bool {
        self.dropped.fetch_add(1, Ordering::Relaxed);
        if video {
            self.awaiting_keyframe.store(true, Ordering::SeqCst);
            self.keyframe_requested.store(true, Ordering::SeqCst);
        }
        false
    }

    fn push(&self, sample: EncodedSample, video: bool) -> Result<bool, CastError> {
        let tx = self.samples.as_ref().ok_or(CastError::NotLive)?;
        let limit = if video {
            MAX_VIDEO_SAMPLE
        } else {
            MAX_AUDIO_SAMPLE
        };
        if sample.data.len() > limit {
            return Ok(self.drop_sample(video));
        }
        if video && !sample.is_keyframe && self.awaiting_keyframe.load(Ordering::SeqCst) {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return Ok(false);
        }
        let len = sample.data.len();
        if self
            .queued_bytes
            .load(Ordering::Relaxed)
            .saturating_add(len)
            > QUEUE_BYTES
        {
            return Ok(self.drop_sample(video));
        }
        let sample = Sample {
            data: Bytes::from(sample.data),
            pts_us: sample.pts_us,
            duration_us: sample.duration_us,
            is_keyframe: sample.is_keyframe,
        };
        let item = if video {
            Pushed::Video(sample)
        } else {
            Pushed::Audio(sample)
        };
        self.queued_bytes.fetch_add(len, Ordering::Relaxed);
        if tx.try_send(item).is_err() {
            self.queued_bytes.fetch_sub(len, Ordering::Relaxed);
            return Ok(self.drop_sample(video));
        }
        if video {
            self.awaiting_keyframe.store(false, Ordering::SeqCst);
        }
        Ok(true)
    }

    fn spawn_route_monitor(self: &Arc<Self>, rt: &tokio::runtime::Handle) {
        let weak = Arc::downgrade(self);
        let wake = self.route_changed.clone();
        let task = rt.spawn(async move {
            loop {
                tokio::select! {
                    () = wake.notified() => {}
                    () = tokio::time::sleep(ROUTE_CHECK) => {}
                }
                let Some(stream) = weak.upgrade() else { return };
                stream.check_route(route_to).await;
                stream.check_stall().await;
            }
        });
        self.lock().tasks.push(task.abort_handle());
    }

    /// Reloads the stream when the device is supposed to be playing but has stopped polling the
    /// playlist, which is how a frozen receiver looks from here. Rate limited.
    async fn check_stall(&self) {
        let Some(local) = self.local.get() else {
            return;
        };
        if self.samples.is_none() {
            return;
        }
        let (session, silent, url) = {
            let inner = self.lock();
            let (Some(session), Some(server)) = (inner.session.clone(), inner.server.as_ref())
            else {
                return;
            };
            let bind = *local
                .bind
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (
                session,
                server.since_last_playlist(),
                server.url(bind, &local.name),
            )
        };
        if !matches!(
            session.state(),
            cast_session::SessionState::Loaded
                | cast_session::SessionState::Playing
                | cast_session::SessionState::Buffering
        ) || silent < STALL_AFTER
        {
            return;
        }
        {
            let mut last = self
                .last_stall_reload
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if last.is_some_and(|at| at.elapsed() < STALL_COOLDOWN) {
                return;
            }
            *last = Some(std::time::Instant::now());
        }
        tracing::warn!(
            "receiver stopped polling the playlist for {silent:?}; reloading the stream"
        );
        session.reload(url).await;
    }

    /// Moves the server when the local address that routes to the device has changed.
    async fn check_route(&self, route: impl Fn(Ipv4Addr) -> Option<Ipv4Addr>) {
        let Some(local) = self.local.get() else {
            return;
        };
        let Some(now) = route(local.device) else {
            return;
        };
        let current = *local
            .bind
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if now == current {
            return;
        }
        if let Err(e) = self.rebind(now).await {
            tracing::warn!("could not move the media server to {now}: {e}");
        }
    }

    /// Starts a new server on `bind` over the same stores, retires the old one and points the
    /// session at the new URL.
    pub(crate) async fn rebind(&self, bind: Ipv4Addr) -> Result<(), CastError> {
        let Some(local) = self.local.get() else {
            return Ok(());
        };
        let (live, files) = {
            let inner = self.lock();
            let Some(server) = &inner.server else {
                return Ok(());
            };
            (server.live().clone(), server.files().clone())
        };
        let config = ServerConfig {
            bind,
            ..local.config
        };
        let fresh = MediaServer::start_with(config, live, files)
            .await
            .map_err(server_err)?;
        let url = fresh.url(bind, &local.name);
        let (old, session) = {
            let mut inner = self.lock();
            if inner.stopped {
                drop(inner);
                let mut fresh = fresh;
                fresh.shutdown();
                return Ok(());
            }
            (inner.server.replace(fresh), inner.session.clone())
        };
        *local
            .bind
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = bind;
        if let Some(mut old) = old {
            old.shutdown();
        }
        if let Some(session) = session {
            session.reload(url).await;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn server_port(&self) -> Option<u16> {
        self.lock().server.as_ref().map(MediaServer::port)
    }

    #[cfg(test)]
    pub(crate) fn server_url(&self, name: &str) -> Option<String> {
        let bind = *self.local.get()?.bind.lock().ok()?;
        self.lock().server.as_ref().map(|s| s.url(bind, name))
    }
}

#[uniffi::export]
impl CastStream {
    /// Queues an encoded video sample. Returns false if it was dropped: the queue was full, the
    /// sample was oversized, or the stream is waiting for a keyframe after an earlier drop.
    /// After a drop, [`CastStream::take_keyframe_request`] turns true and every non-keyframe is
    /// refused until the encoder delivers a keyframe, so the device never sees a broken
    /// reference chain.
    pub fn push_video(&self, sample: EncodedSample) -> Result<bool, CastError> {
        self.push(sample, true)
    }

    /// Queues an encoded audio sample. Returns false if dropped.
    ///
    /// Streams prepared with `prepare_live_cast_with_transport` refuse untagged audio, because
    /// the codec depends on the transport in use; use `push_audio_tagged` there.
    pub fn push_audio(&self, sample: EncodedSample) -> Result<bool, CastError> {
        if self.transport.load(Ordering::SeqCst) != mirror::HLS {
            return Ok(false);
        }
        self.push(sample, false)
    }

    /// Samples dropped so far because the core could not keep up.
    pub fn dropped_samples(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// True once after video samples were dropped: the encoder should force a keyframe now.
    /// Poll it after every push, or at least once per frame interval.
    pub fn take_keyframe_request(&self) -> bool {
        self.keyframe_requested.swap(false, Ordering::SeqCst)
    }

    /// Tells the stream the network may have changed (wake, Wi-Fi roam, interface switch). The
    /// core re-checks the route to the device at once and moves its server if needed. It also
    /// checks on its own every two seconds, so this only shortens the delay. The connection to
    /// the device is probed too: if it is dead the session reconnects within a few seconds
    /// instead of waiting out the 15 s heartbeat timeout.
    pub fn notify_network_changed(&self) {
        self.route_changed.notify_one();
        if let (Some(s), Some(rt)) = (self.session(), runtime::try_handle()) {
            rt.spawn(async move { s.probe().await });
        }
    }

    /// Sets device volume, 0.0 to 1.0.
    pub fn set_volume(&self, level: f32) {
        self.lock().audio.volume = Some(level);
        if let (Some(m), Some(rt)) = (self.mirror(), runtime::try_handle()) {
            rt.spawn(async move { m.set_volume(level).await });
        } else if let (Some(s), Some(rt)) = (self.session(), runtime::try_handle()) {
            rt.spawn(async move { s.set_volume(level).await });
        }
    }

    /// Mutes or unmutes the device.
    pub fn set_muted(&self, muted: bool) {
        self.lock().audio.muted = Some(muted);
        if let (Some(m), Some(rt)) = (self.mirror(), runtime::try_handle()) {
            rt.spawn(async move { m.set_muted(muted).await });
        } else if let (Some(s), Some(rt)) = (self.session(), runtime::try_handle()) {
            rt.spawn(async move { s.set_muted(muted).await });
        }
    }

    /// Resumes playback.
    pub fn play(&self) {
        if let (Some(s), Some(rt)) = (self.session(), runtime::try_handle()) {
            rt.spawn(async move { s.play().await });
        }
    }

    /// Pauses playback.
    pub fn pause(&self) {
        if let (Some(s), Some(rt)) = (self.session(), runtime::try_handle()) {
            rt.spawn(async move { s.pause().await });
        }
    }

    /// Stops the receiver app, the server and all tasks. Resolves when the device has been told.
    pub async fn stop(&self) {
        let session = self.session();
        let mirror = self.mirror();
        if let (Some(s), Some(rt)) = (session, runtime::try_handle()) {
            let _ = rt.spawn(async move { s.stop().await }).await;
        }
        if let (Some(m), Some(rt)) = (mirror, runtime::try_handle()) {
            let _ = rt.spawn(async move { m.stop().await }).await;
        }
        let mut inner = self.lock();
        inner.stopped = true;
        inner.tasks.drain(..).for_each(|t| t.abort());
        if let Some(mut server) = inner.server.take() {
            server.shutdown();
        }
    }
}

impl Drop for CastStream {
    fn drop(&mut self) {
        let inner = self
            .inner
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.tasks.drain(..).for_each(|t| t.abort());
        if let Some(session) = &inner.session {
            session.request_stop();
        }
        if let Some(mirror) = &inner.mirror {
            mirror.request_stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::TcpStream,
        time::Instant,
    };

    use super::*;

    #[derive(Default)]
    struct Recorder {
        states: Mutex<Vec<CastState>>,
    }

    impl StateListener for Recorder {
        fn state_changed(&self, state: CastState) {
            self.states.lock().unwrap().push(state);
        }

        fn certificate_seen(&self, _sha256: Vec<u8>) {}
    }

    fn device() -> CastDevice {
        CastDevice {
            id: "id".into(),
            name: "Test".into(),
            model: "Test".into(),
            host: "127.0.0.1".into(),
            port: 1,
        }
    }

    fn video() -> VideoParams {
        VideoParams {
            width: 1280,
            height: 720,
            sps: vec![0x67, 0x64, 0x00, 0x1f, 0xac],
            pps: vec![0x68, 0xee, 0x3c],
        }
    }

    fn sample(pts_us: i64, key: bool, len: usize) -> EncodedSample {
        EncodedSample {
            data: vec![9; len],
            pts_us,
            duration_us: 33_333,
            is_keyframe: key,
        }
    }

    fn live(profile: LatencyProfile) -> (Arc<CastStream>, Arc<Recorder>) {
        let recorder = Arc::new(Recorder::default());
        let stream = CastEngine::new()
            .prepare_live_cast_tuned(device(), video(), None, None, profile, recorder.clone())
            .unwrap();
        (stream, recorder)
    }

    fn get(port: u16, path: &str) -> String {
        let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        write!(
            s,
            "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    }

    fn path(stream: &CastStream, name: &str) -> String {
        let url = stream.server_url(name).unwrap();
        let rest = url.strip_prefix("http://").unwrap();
        rest[rest.find('/').unwrap()..].to_owned()
    }

    fn stop(stream: &CastStream) {
        runtime::handle().unwrap().block_on(stream.stop());
    }

    #[test]
    fn a_dropped_video_sample_demands_a_keyframe_and_blocks_deltas() {
        let (stream, _) = live(LatencyProfile::Balanced);
        assert!(stream.push_video(sample(0, true, 100)).unwrap());
        assert!(!stream.take_keyframe_request());
        assert!(
            !stream
                .push_video(sample(1, false, MAX_VIDEO_SAMPLE + 1))
                .unwrap()
        );
        assert!(stream.take_keyframe_request());
        assert!(!stream.take_keyframe_request(), "the request is consumed");
        assert!(
            !stream.push_video(sample(2, false, 10)).unwrap(),
            "deltas wait for a keyframe"
        );
        assert!(stream.push_video(sample(3, true, 10)).unwrap());
        assert!(
            stream.push_video(sample(4, false, 10)).unwrap(),
            "stream is healthy again"
        );
        assert_eq!(stream.dropped_samples(), 2);
        stop(&stream);
    }

    #[test]
    fn dropped_audio_does_not_ask_for_a_keyframe() {
        let (stream, _) = live(LatencyProfile::Balanced);
        assert!(
            !stream
                .push_audio(sample(0, true, MAX_AUDIO_SAMPLE + 1))
                .unwrap()
        );
        assert!(!stream.take_keyframe_request());
        assert!(stream.push_video(sample(0, false, 10)).unwrap());
        stop(&stream);
    }

    #[test]
    fn files_and_urls_reject_pushes() {
        let engine = CastEngine::new();
        let stream = engine
            .cast_url(
                device(),
                "https://example.com/a.mp4".into(),
                String::new(),
                None,
                Arc::new(Recorder::default()),
            )
            .unwrap();
        assert!(matches!(
            stream.push_video(sample(0, true, 1)),
            Err(CastError::NotLive)
        ));
        assert!(
            stream.server_port().is_none(),
            "a URL cast runs no local server"
        );
        stop(&stream);
    }

    #[test]
    fn cast_url_validates_everything_it_forwards() {
        let engine = CastEngine::new();
        let l: Arc<dyn StateListener> = Arc::new(Recorder::default());
        let url = |u: &str, ct: &str, pin: Option<Vec<u8>>| {
            engine
                .cast_url(device(), u.into(), ct.into(), pin, l.clone())
                .err()
        };
        assert!(matches!(
            url("file:///etc/passwd", "", None),
            Some(CastError::BadUrl { .. })
        ));
        assert!(matches!(
            url("https://u:p@e.com/a", "", None),
            Some(CastError::BadUrl { .. })
        ));
        assert!(matches!(
            url("https://e.com/a", "bad", None),
            Some(CastError::BadUrl { .. })
        ));
        assert!(matches!(
            url("https://e.com/a", "", Some(vec![1; 5])),
            Some(CastError::BadPin)
        ));
        let mut bad = device();
        bad.host = "0.0.0.0".into();
        assert!(matches!(
            engine
                .cast_url(
                    bad,
                    "https://e.com/a".into(),
                    String::new(),
                    None,
                    l.clone()
                )
                .err(),
            Some(CastError::BadAddress { .. })
        ));
        let mut bad = device();
        bad.host = "::1".into();
        assert!(matches!(
            engine
                .cast_url(bad, "https://e.com/a".into(), String::new(), None, l)
                .err(),
            Some(CastError::BadAddress { .. })
        ));
    }

    #[test]
    fn a_malformed_pin_never_downgrades_to_trust_on_first_use() {
        let engine = CastEngine::new();
        let err = engine
            .prepare_live_cast(
                device(),
                video(),
                None,
                Some(vec![0; 31]),
                Arc::new(Recorder::default()),
            )
            .err();
        assert!(matches!(err, Some(CastError::BadPin)));
        let err = engine
            .cast_file(
                device(),
                "/nonexistent".into(),
                String::new(),
                Some(vec![]),
                Arc::new(Recorder::default()),
            )
            .err();
        assert!(matches!(err, Some(CastError::BadPin)));
    }

    #[test]
    fn invalid_stream_parameters_are_refused() {
        let engine = CastEngine::new();
        let mut v = video();
        v.sps.clear();
        let err = engine
            .prepare_live_cast(device(), v, None, None, Arc::new(Recorder::default()))
            .err();
        assert!(matches!(err, Some(CastError::Media { .. })));
    }

    #[test]
    fn calling_from_a_core_thread_is_an_error_not_a_deadlock() {
        let rt = runtime::handle().unwrap();
        let result = rt.block_on(async {
            CastEngine::new()
                .prepare_live_cast(device(), video(), None, None, Arc::new(Recorder::default()))
                .err()
        });
        assert!(matches!(result, Some(CastError::Server { .. })));
    }

    #[test]
    fn the_server_moves_to_a_new_port_and_keeps_the_window() {
        let (stream, _) = live(LatencyProfile::Balanced);
        let before = stream.server_port().unwrap();
        let first = get(before, &path(&stream, "init.mp4"));
        assert!(
            first.starts_with("HTTP/1.1 200"),
            "{first:?} {}",
            path(&stream, "init.mp4")
        );
        runtime::handle()
            .unwrap()
            .block_on(stream.rebind(Ipv4Addr::LOCALHOST))
            .unwrap();
        let after = stream.server_port().unwrap();
        assert_ne!(before, after);
        assert!(
            get(after, &path(&stream, "init.mp4")).starts_with("HTTP/1.1 200"),
            "same window, new socket"
        );
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            TcpStream::connect((Ipv4Addr::LOCALHOST, before)).is_err(),
            "the old listener is gone"
        );
        stop(&stream);
    }

    #[test]
    fn a_route_check_that_finds_no_change_leaves_the_server_alone() {
        let (stream, _) = live(LatencyProfile::Balanced);
        let port = stream.server_port().unwrap();
        let rt = runtime::handle().unwrap();
        rt.block_on(stream.check_route(|_| Some(Ipv4Addr::LOCALHOST)));
        rt.block_on(stream.check_route(|_| None));
        assert_eq!(stream.server_port(), Some(port));
        stop(&stream);
    }

    #[test]
    fn stopping_twice_and_dropping_are_safe() {
        let (stream, _) = live(LatencyProfile::Balanced);
        stop(&stream);
        stop(&stream);
        assert!(stream.server_port().is_none());
        drop(stream);
    }

    fn segment_latency_ms(profile: LatencyProfile) -> (f64, usize) {
        let (stream, _) = live(profile);
        let port = stream.server_port().unwrap();
        let seg_us = profile.segment_us();
        let frame_us = 33_333;
        let per_segment = seg_us / frame_us;
        let mut pts = 0;
        for i in 0..per_segment {
            assert!(stream.push_video(sample(pts, i == 0, 20_000)).unwrap());
            pts += frame_us;
        }
        let started = Instant::now();
        assert!(
            stream
                .push_video(sample(seg_us.max(pts), true, 20_000))
                .unwrap()
        );
        let playlist_path = path(&stream, "index.m3u8");
        let (elapsed, playlist) = loop {
            let body = get(port, &playlist_path);
            if body.starts_with("HTTP/1.1 200") {
                break (started.elapsed(), body);
            }
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "segment never appeared"
            );
            std::thread::sleep(Duration::from_millis(1));
        };
        assert!(playlist.contains("seg-1.m4s"));
        let size = get(port, &path(&stream, "seg-1.m4s")).len();
        stop(&stream);
        (elapsed.as_secs_f64() * 1000.0, size)
    }

    #[test]
    fn the_rust_side_adds_only_milliseconds_between_a_keyframe_and_a_servable_segment() {
        for profile in [LatencyProfile::Balanced, LatencyProfile::Low] {
            let (ms, size) = segment_latency_ms(profile);
            println!(
                "latency-measure {profile:?}: keyframe push to playlist over loopback {ms:.1} ms, segment {size} bytes"
            );
            assert!(ms < 100.0, "{profile:?} took {ms} ms");
        }
    }

    #[test]
    fn the_low_profile_advertises_a_start_offset_and_shorter_segments() {
        let (stream, _) = live(LatencyProfile::Low);
        let port = stream.server_port().unwrap();
        for i in 0..15 {
            stream.push_video(sample(i * 33_333, i == 0, 100)).unwrap();
        }
        stream.push_video(sample(500_000, true, 100)).unwrap();
        let playlist_path = path(&stream, "index.m3u8");
        let started = Instant::now();
        let body = loop {
            let body = get(port, &playlist_path);
            if body.starts_with("HTTP/1.1 200") || started.elapsed() > Duration::from_secs(2) {
                break body;
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        assert!(body.contains("#EXT-X-START:TIME-OFFSET=-1.500"), "{body}");
        assert!(
            body.contains("#EXT-X-TARGETDURATION:1") && body.contains("#EXTINF:0.500"),
            "{body}"
        );
        stop(&stream);
    }

    #[test]
    fn nothing_restarts_after_stop() {
        let (stream, _) = live(LatencyProfile::Balanced);
        stop(&stream);
        runtime::handle()
            .unwrap()
            .block_on(stream.rebind(Ipv4Addr::LOCALHOST))
            .unwrap();
        assert!(
            stream.server_port().is_none(),
            "a late rebind must not resurrect the server"
        );
        assert!(stream.session().is_none() || stream.lock().stopped);
    }

    #[test]
    fn a_dead_pipeline_is_reported_as_failed() {
        let rt = runtime::handle().unwrap();
        let recorder = Arc::new(Recorder::default());
        let pump = rt.spawn(async {
            #[allow(clippy::panic)]
            {
                panic!("pump bug");
            }
        });
        rt.block_on(supervise_pump(
            pump,
            recorder.clone(),
            std::sync::Weak::new(),
        ));
        let deadline = Instant::now() + Duration::from_secs(2);
        while recorder.states.lock().unwrap().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let states = recorder.states.lock().unwrap();
        assert!(
            matches!(states.first(), Some(CastState::Failed { .. })),
            "{states:?}"
        );
    }

    #[test]
    fn a_pipeline_that_was_stopped_is_not_reported() {
        let rt = runtime::handle().unwrap();
        let recorder = Arc::new(Recorder::default());
        let pump = rt.spawn(std::future::pending::<()>());
        let abort = pump.abort_handle();
        let supervisor = rt.spawn(supervise_pump(
            pump,
            recorder.clone(),
            std::sync::Weak::new(),
        ));
        abort.abort();
        rt.block_on(supervisor).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(recorder.states.lock().unwrap().is_empty());
    }
}
