//! The async driver: one UDP socket, one task, any number of streams.
//!
//! [`Streamer`] owns a connected UDP socket and one [`FrameSender`] per stream. Frames come in
//! through bounded queues and never block the caller; a full queue drops the frame and demands
//! a key frame. Receiver feedback and the pacing and repair timers run in the same task, so the
//! sender state machines need no locks.

use std::{
    net::{IpAddr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use tokio::{
    net::UdpSocket,
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::{Instant as TokioInstant, sleep_until},
};

use crate::{
    Error,
    clock::NtpClock,
    delay::{DelayConfig, DelayController, DelaySample},
    offer::{AcceptedStream, AudioCodec, Negotiated},
    sender::{FrameSender, PushOutcome, SenderConfig, SenderStats, StreamKind, StreamParams},
    wire::parse_receiver_rtcp,
};

/// One stream to send: its identity and tuning.
#[derive(Debug, Clone)]
pub struct StreamSetup {
    /// Keys, SSRC and payload type.
    pub params: StreamParams,
    /// Pacing and queue limits.
    pub config: SenderConfig,
}

/// Everything [`Streamer::start`] needs.
#[derive(Debug, Clone)]
pub struct StreamerConfig {
    /// Receiver address: its IP and the UDP port from the ANSWER.
    pub remote: SocketAddr,
    /// Local address to send from, normally the interface that routes to the receiver.
    pub local: IpAddr,
    /// Video stream.
    pub video: Option<StreamSetup>,
    /// Audio stream.
    pub audio: Option<StreamSetup>,
    /// Playout delay tuning, `None` to keep the delay from the OFFER.
    pub adaptive_delay: Option<DelayConfig>,
    /// Interval between RTCP sender reports.
    pub sender_report_interval: Duration,
    /// The session ends when the receiver sends nothing for this long after streaming began.
    pub silence_timeout: Duration,
}

impl StreamerConfig {
    /// Builds a configuration from a negotiated answer, with default tuning.
    pub fn from_negotiated(
        remote_ip: IpAddr,
        local: IpAddr,
        negotiated: &Negotiated,
        max_bitrate: u32,
        initial_delay_ms: u16,
    ) -> Self {
        let setup = |a: &AcceptedStream, kind, config| StreamSetup {
            params: StreamParams {
                kind,
                ssrc: a.secrets.ssrc,
                payload_type: a.secrets.payload_type,
                clock_rate: a.secrets.clock_rate,
                cipher: a.secrets.cipher.clone(),
                receiver_ssrc: a.receiver_ssrc,
            },
            config,
        };
        Self {
            remote: SocketAddr::new(remote_ip, negotiated.udp_port),
            local,
            video: negotiated
                .video
                .as_ref()
                .map(|v| setup(v, StreamKind::Video, SenderConfig::video(max_bitrate))),
            audio: negotiated
                .audio
                .as_ref()
                .map(|(a, _): &(AcceptedStream, AudioCodec)| {
                    setup(a, StreamKind::Audio, SenderConfig::audio())
                }),
            adaptive_delay: Some(DelayConfig::new(initial_delay_ms)),
            sender_report_interval: Duration::from_millis(500),
            silence_timeout: Duration::from_secs(10),
        }
    }
}

/// An encoded video frame in Annex B form.
#[derive(Debug, Clone)]
pub struct VideoFrame {
    /// Annex B access unit, parameter sets included on key frames.
    pub annex_b: Vec<u8>,
    /// Independently decodable.
    pub key: bool,
    /// Capture time in microseconds.
    pub pts_us: i64,
}

/// An encoded audio frame, one codec packet.
#[derive(Debug, Clone)]
pub struct AudioFrame {
    /// Codec payload.
    pub data: Vec<u8>,
    /// Capture time in microseconds.
    pub pts_us: i64,
}

/// What happened to a frame handed to [`Streamer::send_video`] or [`Streamer::send_audio`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendStatus {
    /// Accepted for sending.
    Queued,
    /// Dropped: the queue was full, or a key frame is needed first.
    Dropped,
    /// The stream is not part of this session.
    NoSuchStream,
    /// The session has ended.
    Closed,
}

/// Why a session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    /// [`Streamer::shutdown`] or drop.
    Shutdown,
    /// The receiver stopped sending feedback.
    ReceiverSilent,
    /// The socket failed.
    SocketError,
}

/// Live numbers of a session.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamerStats {
    /// Video stream counters.
    pub video: Option<SenderStats>,
    /// Audio stream counters.
    pub audio: Option<SenderStats>,
    /// Milliseconds since the receiver last sent anything usable.
    pub receiver_silence_ms: Option<u64>,
    /// Playout delay the sender currently wants, milliseconds.
    pub target_delay_ms: Option<u16>,
    /// 95th percentile of the time from sending a video frame to its acknowledgement over the
    /// last second, milliseconds.
    pub ack_p95_ms: Option<f64>,
    /// Set once the session has ended.
    pub ended: Option<EndReason>,
}

const VIDEO_QUEUE: usize = 8;
const AUDIO_QUEUE: usize = 128;
const TICK: Duration = Duration::from_millis(50);
const STATS_EVERY: Duration = Duration::from_millis(100);
const ADAPT_EVERY: Duration = Duration::from_secs(1);

/// Handle to a running streaming session. Dropping it stops the task.
pub struct Streamer {
    video: Option<mpsc::Sender<VideoFrame>>,
    audio: Option<mpsc::Sender<AudioFrame>>,
    awaiting_key: AtomicBool,
    keyframe: Arc<AtomicBool>,
    stats: watch::Receiver<StreamerStats>,
    stop: Mutex<Option<oneshot::Sender<()>>>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl Streamer {
    /// Opens the socket and starts the task. Nothing is sent until frames are queued, apart
    /// from sender reports.
    pub async fn start(config: StreamerConfig) -> Result<Self, Error> {
        if config.video.is_none() && config.audio.is_none() {
            return Err(Error::Config("a session needs at least one stream"));
        }
        let socket = UdpSocket::bind(SocketAddr::new(config.local, 0)).await?;
        socket.connect(config.remote).await?;
        let now = TokioInstant::now().into_std();
        let video = config
            .video
            .as_ref()
            .map(|s| FrameSender::new(s.params.clone(), s.config.clone(), now));
        let audio = config
            .audio
            .as_ref()
            .map(|s| FrameSender::new(s.params.clone(), s.config.clone(), now));
        let (video_tx, video_rx) = mpsc::channel(VIDEO_QUEUE);
        let (audio_tx, audio_rx) = mpsc::channel(AUDIO_QUEUE);
        let (stats_tx, stats) = watch::channel(StreamerStats::default());
        let (stop_tx, stop_rx) = oneshot::channel();
        let keyframe = Arc::new(AtomicBool::new(false));
        let driver = Driver {
            socket,
            clock: NtpClock::new(now),
            delay: config
                .adaptive_delay
                .filter(|_| video.is_some())
                .map(DelayController::new),
            video,
            audio,
            video_rx,
            audio_rx,
            stats_tx,
            keyframe: keyframe.clone(),
            sender_report_interval: config.sender_report_interval,
            silence_timeout: config.silence_timeout,
            started: now,
            last_rx: None,
            last_nacked: 0,
            last_packets: 0,
            ack_p95_ms: None,
        };
        let task = tokio::spawn(driver.run(stop_rx));
        Ok(Self {
            video: config.video.is_some().then_some(video_tx),
            audio: config.audio.is_some().then_some(audio_tx),
            awaiting_key: AtomicBool::new(false),
            keyframe,
            stats,
            stop: Mutex::new(Some(stop_tx)),
            task: Mutex::new(Some(task)),
        })
    }

    /// Queues a video frame without blocking. A dropped frame turns on
    /// [`Streamer::take_keyframe_request`] and refuses delta frames until a key frame arrives.
    pub fn send_video(&self, frame: VideoFrame) -> SendStatus {
        let Some(tx) = &self.video else {
            return SendStatus::NoSuchStream;
        };
        if !frame.key && self.awaiting_key.load(Ordering::Acquire) {
            return SendStatus::Dropped;
        }
        let key = frame.key;
        match tx.try_send(frame) {
            Ok(()) => {
                if key {
                    self.awaiting_key.store(false, Ordering::Release);
                }
                SendStatus::Queued
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.awaiting_key.store(true, Ordering::Release);
                self.keyframe.store(true, Ordering::Release);
                SendStatus::Dropped
            }
            Err(mpsc::error::TrySendError::Closed(_)) => SendStatus::Closed,
        }
    }

    /// Queues an audio frame without blocking.
    pub fn send_audio(&self, frame: AudioFrame) -> SendStatus {
        let Some(tx) = &self.audio else {
            return SendStatus::NoSuchStream;
        };
        match tx.try_send(frame) {
            Ok(()) => SendStatus::Queued,
            Err(mpsc::error::TrySendError::Full(_)) => SendStatus::Dropped,
            Err(mpsc::error::TrySendError::Closed(_)) => SendStatus::Closed,
        }
    }

    /// True once after the encoder should produce a key frame: the receiver asked for one, or
    /// frames were dropped.
    pub fn take_keyframe_request(&self) -> bool {
        self.keyframe.swap(false, Ordering::AcqRel)
    }

    /// Latest numbers.
    pub fn stats(&self) -> StreamerStats {
        self.stats.borrow().clone()
    }

    /// A receiver that wakes on every statistics update (about ten per second).
    pub fn subscribe(&self) -> watch::Receiver<StreamerStats> {
        self.stats.clone()
    }

    /// Resolves with the reason once the session has ended.
    pub async fn closed(&self) -> EndReason {
        let mut rx = self.stats.clone();
        match rx.wait_for(|s| s.ended.is_some()).await {
            Ok(s) => s.ended.unwrap_or(EndReason::Shutdown),
            Err(_) => EndReason::Shutdown,
        }
    }

    /// Stops the task and waits for it. Safe to call more than once and from several clones of
    /// an `Arc<Streamer>`.
    pub async fn stop(&self) {
        self.signal_stop();
        let task = self
            .task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(task) = task {
            let _ = task.await;
        }
    }

    /// Consuming form of [`Streamer::stop`].
    pub async fn shutdown(self) {
        self.stop().await;
    }

    fn signal_stop(&self) {
        let stop = self
            .stop
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(stop) = stop {
            let _ = stop.send(());
        }
    }
}

impl Drop for Streamer {
    fn drop(&mut self) {
        self.signal_stop();
    }
}

struct Driver {
    socket: UdpSocket,
    clock: NtpClock,
    delay: Option<DelayController>,
    video: Option<FrameSender>,
    audio: Option<FrameSender>,
    video_rx: mpsc::Receiver<VideoFrame>,
    audio_rx: mpsc::Receiver<AudioFrame>,
    stats_tx: watch::Sender<StreamerStats>,
    keyframe: Arc<AtomicBool>,
    sender_report_interval: Duration,
    silence_timeout: Duration,
    started: std::time::Instant,
    last_rx: Option<std::time::Instant>,
    last_nacked: u64,
    last_packets: u64,
    ack_p95_ms: Option<f64>,
}

fn now() -> std::time::Instant {
    TokioInstant::now().into_std()
}

impl Driver {
    async fn run(mut self, mut stop: oneshot::Receiver<()>) {
        let mut buf = vec![0u8; 2048];
        let mut next_report = now();
        let mut next_stats = now();
        let mut next_adapt = now() + ADAPT_EVERY;
        let mut next_tick = now() + TICK;
        let reason = loop {
            self.flush().await;
            let t = now();
            if t >= next_report {
                self.send_reports(t).await;
                next_report = t + self.sender_report_interval;
            }
            if t >= next_tick {
                self.video
                    .iter_mut()
                    .chain(self.audio.iter_mut())
                    .for_each(|s| s.on_timeout(t));
                next_tick = t + TICK;
            }
            if t >= next_adapt {
                self.adapt(t);
                next_adapt = t + ADAPT_EVERY;
            }
            if t >= next_stats {
                if let Some(reason) = self.publish(t) {
                    break reason;
                }
                next_stats = t + STATS_EVERY;
            }
            let wake = [
                Some(next_report),
                Some(next_tick),
                Some(next_stats),
                Some(next_adapt),
                self.video.as_ref().and_then(|s| s.poll_timeout(t)),
                self.audio.as_ref().and_then(|s| s.poll_timeout(t)),
            ]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(next_tick);
            tokio::select! {
                biased;
                _ = &mut stop => break EndReason::Shutdown,
                r = self.socket.recv(&mut buf) => match r {
                    Ok(n) => {
                        let datagram = buf.get(..n).unwrap_or_default().to_vec();
                        self.on_datagram(&datagram);
                    }
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::ConnectionReset) => {}
                    Err(e) => {
                        tracing::warn!("streaming socket failed: {e}");
                        break EndReason::SocketError;
                    }
                },
                Some(f) = self.video_rx.recv() => self.on_video(&f),
                Some(f) = self.audio_rx.recv() => self.on_audio(&f),
                () = sleep_until(TokioInstant::from_std(wake)) => {}
            }
        };
        self.stats_tx.send_modify(|s| s.ended = Some(reason));
    }

    fn on_video(&mut self, frame: &VideoFrame) {
        if let Some(sender) = &mut self.video {
            let outcome = sender.push_frame(now(), &frame.annex_b, frame.key, frame.pts_us);
            if let PushOutcome::Dropped(reason) = outcome {
                tracing::debug!("video frame dropped: {reason:?}");
            }
            if sender.take_keyframe_request() {
                self.keyframe.store(true, Ordering::Release);
            }
        }
    }

    fn on_audio(&mut self, frame: &AudioFrame) {
        if let Some(sender) = &mut self.audio {
            sender.push_frame(now(), &frame.data, true, frame.pts_us);
        }
    }

    async fn flush(&mut self) {
        let t = now();
        for sender in self.video.iter_mut().chain(self.audio.iter_mut()) {
            while let Some(packet) = sender.poll_transmit(t) {
                if let Err(e) = self.socket.send(&packet).await {
                    tracing::debug!("send failed: {e}");
                }
            }
        }
    }

    async fn send_reports(&mut self, t: std::time::Instant) {
        for sender in self.video.iter().chain(self.audio.iter()) {
            let report = sender.sender_report(t, &self.clock);
            if let Err(e) = self.socket.send(&report).await {
                tracing::debug!("sender report failed: {e}");
            }
        }
    }

    fn on_datagram(&mut self, datagram: &[u8]) {
        let t = now();
        let Ok(rtcp) = parse_receiver_rtcp(datagram) else {
            return;
        };
        self.last_rx = Some(t);
        for sender in self.video.iter_mut().chain(self.audio.iter_mut()) {
            for (_, block) in &rtcp.report_blocks {
                sender.on_report_block(t, block, &self.clock);
            }
            for fb in &rtcp.feedback {
                if sender.receiver_ssrc().is_none_or(|r| r == fb.receiver_ssrc) {
                    sender.on_feedback(t, fb);
                }
            }
            for (receiver, ssrc) in &rtcp.picture_loss {
                if *ssrc == sender.ssrc() && sender.receiver_ssrc().is_none_or(|r| r == *receiver) {
                    sender.on_picture_loss(t);
                }
            }
        }
        if self
            .video
            .as_mut()
            .is_some_and(FrameSender::take_keyframe_request)
        {
            self.keyframe.store(true, Ordering::Release);
        }
    }

    fn adapt(&mut self, t: std::time::Instant) {
        let (Some(video), Some(delay)) = (&mut self.video, &mut self.delay) else {
            return;
        };
        let stats = video.stats();
        let packets = stats.packets_sent - stats.packets_retransmitted;
        let ack_p95 = p95(video.take_ack_latencies());
        self.ack_p95_ms = ack_p95.map(|d| d.as_secs_f64() * 1000.0);
        let sample = DelaySample {
            packets: packets.saturating_sub(self.last_packets),
            nacked: stats.nack_packets.saturating_sub(self.last_nacked),
            ack_p95,
        };
        self.last_packets = packets;
        self.last_nacked = stats.nack_packets;
        if let Some(ms) = delay.observe(t, sample) {
            tracing::info!("playout delay {} ms -> {ms} ms", stats.target_delay_ms);
            video.set_target_delay(ms, t);
        }
    }

    fn publish(&mut self, t: std::time::Instant) -> Option<EndReason> {
        let silence = self.last_rx.map_or_else(
            || t.saturating_duration_since(self.started),
            |r| t.saturating_duration_since(r),
        );
        // Silence only matters while the receiver owes us acknowledgements; an idle stream
        // (a static screen) legitimately draws no feedback.
        let awaiting_acks = self
            .video
            .iter()
            .chain(self.audio.iter())
            .any(|s| s.stats().in_flight > 0);
        let stats = StreamerStats {
            video: self.video.as_ref().map(FrameSender::stats),
            audio: self.audio.as_ref().map(FrameSender::stats),
            receiver_silence_ms: Some(u64::try_from(silence.as_millis()).unwrap_or(u64::MAX)),
            target_delay_ms: self.delay.as_ref().map(DelayController::target_ms),
            ack_p95_ms: self.ack_p95_ms,
            ended: None,
        };
        self.stats_tx.send_replace(stats);
        (awaiting_acks && silence > self.silence_timeout).then_some(EndReason::ReceiverSilent)
    }
}

fn p95(mut samples: Vec<Duration>) -> Option<Duration> {
    if samples.is_empty() {
        return None;
    }
    samples.sort_unstable();
    samples
        .get((samples.len() * 95 / 100).min(samples.len() - 1))
        .copied()
}
