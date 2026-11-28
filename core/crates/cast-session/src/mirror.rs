//! Mirroring sessions: launch the Cast Streaming receiver, negotiate, then stream over UDP.
//!
//! The control channel (TLS, CASTV2) is used to launch application `0F5096E8`, to send the
//! `OFFER` and receive the `ANSWER`, and afterwards only for heartbeats and `STOP`. Media flows
//! over UDP through [`cast_streaming::Streamer`]. Unlike [`crate::session`], a mirror session does
//! not reconnect by itself: a dropped control channel or a silent receiver ends it with an error
//! and the owner starts a new session.

use std::{net::Ipv4Addr, sync::Arc, time::Duration};

use cast_proto::{
    CastMessage,
    namespace::{
        CONNECTION, HEARTBEAT, MIRRORING_RECEIVER, PLATFORM_RECEIVER, RECEIVER, SENDER_ID, WEBRTC,
    },
    payload::{AppPresence, AppSession, Incoming, Request},
};
use cast_streaming::{
    AudioCodec, AudioFrame, AudioOffer, EndReason, OfferBuilder, PendingOffer, SendStatus,
    Streamer, StreamerConfig, StreamerStats, VideoFrame, VideoOffer,
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
    time::{Instant, MissedTickBehavior, interval, sleep_until, timeout},
};

use crate::{
    channel::{Connection, PinPolicy},
    error::SessionError,
    state::SessionState,
};

/// Why a mirror session could not start or ended.
#[derive(Debug, thiserror::Error)]
pub enum MirrorError {
    /// The control channel failed.
    #[error(transparent)]
    Session(#[from] SessionError),
    /// The receiver refused or could not honour the stream offer.
    #[error("the receiver did not accept the stream: {0}")]
    Rejected(String),
    /// The local streaming socket could not be set up.
    #[error("streaming setup failed: {0}")]
    Streaming(String),
}

impl MirrorError {
    /// Whether falling back to another transport (HLS on the Default Media Receiver) is worth
    /// trying: the device is reachable but will not mirror.
    pub fn can_fall_back(&self) -> bool {
        match self {
            Self::Session(e) => matches!(e, SessionError::LaunchRefused(_)),
            Self::Rejected(_) | Self::Streaming(_) => true,
        }
    }

    /// The matching session error for UI and logging.
    pub fn into_session_error(self) -> SessionError {
        match self {
            Self::Session(e) => e,
            Self::Rejected(m) => SessionError::PlaybackFailed(m),
            Self::Streaming(m) => SessionError::Protocol(m),
        }
    }
}

/// Everything needed to start a mirror session.
#[derive(Debug, Clone)]
pub struct MirrorConfig {
    /// Device address.
    pub host: Ipv4Addr,
    /// Device TLS port.
    pub port: u16,
    /// Certificate policy.
    pub pin: PinPolicy,
    /// Local address that routes to the device; UDP is sent from it.
    pub local: Ipv4Addr,
    /// Video to offer.
    pub video: VideoOffer,
    /// Audio to offer, if any.
    pub audio: Option<AudioOffer>,
    /// Playout buffer the receiver starts with, milliseconds.
    pub target_delay_ms: u16,
    /// Let the sender raise and lower the receiver's playout delay while streaming.
    pub adaptive_delay: bool,
    /// Time allowed for TCP plus TLS.
    pub connect_timeout: Duration,
    /// Time allowed for launching the receiver app.
    pub launch_timeout: Duration,
    /// Time allowed for the `ANSWER`.
    pub answer_timeout: Duration,
    /// Interval between heartbeat pings.
    pub heartbeat_interval: Duration,
    /// Silence on the control channel after which the session fails.
    pub heartbeat_timeout: Duration,
}

impl MirrorConfig {
    /// Defaults: 250 ms initial playout delay, Chrome's heartbeat timings.
    pub fn new(host: Ipv4Addr, port: u16, local: Ipv4Addr, video: VideoOffer) -> Self {
        Self {
            host,
            port,
            pin: PinPolicy::TrustOnFirstUse,
            local,
            video,
            audio: None,
            target_delay_ms: 250,
            adaptive_delay: true,
            connect_timeout: Duration::from_secs(8),
            launch_timeout: Duration::from_secs(15),
            answer_timeout: Duration::from_secs(10),
            heartbeat_interval: Duration::from_secs(5),
            heartbeat_timeout: Duration::from_secs(15),
        }
    }
}

enum Command {
    Stop,
    Volume(cast_proto::payload::VolumeChange),
}

/// A negotiated, streaming mirror session. Dropping it ends the session.
pub struct MirrorSession {
    streamer: Arc<Streamer>,
    state: watch::Receiver<SessionState>,
    fingerprint: [u8; 32],
    commands: mpsc::Sender<Command>,
    audio_codec: Option<AudioCodec>,
    task: Option<JoinHandle<()>>,
}

fn json(req: &Request<'_>) -> Result<String, SessionError> {
    cast_proto::payload::to_json(req).map_err(|e| SessionError::Protocol(e.to_string()))
}

fn send(conn: &Connection, dest: &str, ns: &str, body: String) -> Result<(), SessionError> {
    conn.tx
        .try_send(CastMessage::json(SENDER_ID, dest, ns, body))
        .map_err(|_| conn.failure().unwrap_or(SessionError::Closed))
}

fn send_req(
    conn: &Connection,
    dest: &str,
    ns: &str,
    req: &Request<'_>,
) -> Result<(), SessionError> {
    send(conn, dest, ns, json(req)?)
}

/// The control channel after launch and negotiation.
struct Established {
    conn: Connection,
    app: AppSession,
    owned: bool,
    ids: u32,
    negotiated: cast_streaming::Negotiated,
}

impl MirrorSession {
    /// Connects, launches the mirroring receiver, negotiates and starts streaming. On error the
    /// receiver app is stopped again when this call launched it, so a fallback transport starts
    /// from a clean device.
    pub async fn start(config: MirrorConfig) -> Result<Self, MirrorError> {
        let (state_tx, state) = watch::channel(SessionState::Connecting { attempt: 0 });
        let mut conn =
            Connection::connect(config.host, config.port, config.pin, config.connect_timeout)
                .await?;
        let fingerprint = conn.fingerprint;
        let _ = state_tx.send(SessionState::Launching);
        let mut launched: Option<String> = None;
        let established = match establish(&config, &mut conn, &mut launched).await {
            Ok((app, owned, ids, negotiated)) => Established {
                conn,
                app,
                owned,
                ids,
                negotiated,
            },
            Err(e) => {
                if let Some(session) = launched {
                    stop_app(&conn, &session, 900).await;
                }
                return Err(e);
            }
        };
        let remote = std::net::IpAddr::V4(config.host);
        let mut streamer = StreamerConfig::from_negotiated(
            remote,
            std::net::IpAddr::V4(config.local),
            &established.negotiated,
            config.video.max_bitrate,
            config.target_delay_ms,
        );
        if !config.adaptive_delay {
            streamer.adaptive_delay = None;
        }
        let streamer = match Streamer::start(streamer).await {
            Ok(s) => Arc::new(s),
            Err(e) => {
                if established.owned {
                    stop_app(&established.conn, &established.app.session_id, 901).await;
                }
                return Err(MirrorError::Streaming(e.to_string()));
            }
        };
        let _ = state_tx.send(SessionState::Loaded);
        let audio_codec = established.negotiated.audio.as_ref().map(|(_, c)| *c);
        let (commands, command_rx) = mpsc::channel(8);
        let task = tokio::spawn(run(
            established,
            streamer.clone(),
            state_tx,
            command_rx,
            config.heartbeat_interval,
            config.heartbeat_timeout,
        ));
        Ok(Self {
            streamer,
            state,
            fingerprint,
            commands,
            audio_codec,
            task: Some(task),
        })
    }

    /// SHA-256 of the device certificate, for pinning.
    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    /// Latest state: `Loaded` once negotiated, `Playing` once the receiver acknowledged video.
    pub fn state(&self) -> SessionState {
        self.state.borrow().clone()
    }

    /// A receiver that wakes on every state change.
    pub fn subscribe(&self) -> watch::Receiver<SessionState> {
        self.state.clone()
    }

    /// Codec the receiver accepted for audio, `None` when it declined or none was offered.
    pub fn audio_codec(&self) -> Option<AudioCodec> {
        self.audio_codec
    }

    /// Queues an Annex B video frame. See [`Streamer::send_video`].
    pub fn send_video(&self, frame: VideoFrame) -> SendStatus {
        self.streamer.send_video(frame)
    }

    /// Queues an audio frame. See [`Streamer::send_audio`].
    pub fn send_audio(&self, frame: AudioFrame) -> SendStatus {
        self.streamer.send_audio(frame)
    }

    /// True once when the encoder should emit a key frame.
    pub fn take_keyframe_request(&self) -> bool {
        self.streamer.take_keyframe_request()
    }

    /// Streaming counters.
    pub fn stats(&self) -> StreamerStats {
        self.streamer.stats()
    }

    /// Sets device volume, clamped to 0.0..=1.0.
    pub async fn set_volume(&self, level: f32) {
        let level = if level.is_finite() {
            level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let _ = self
            .commands
            .send(Command::Volume(cast_proto::payload::VolumeChange {
                level: Some(level),
                muted: None,
            }))
            .await;
    }

    /// Mutes or unmutes the device.
    pub async fn set_muted(&self, muted: bool) {
        let _ = self
            .commands
            .send(Command::Volume(cast_proto::payload::VolumeChange {
                level: None,
                muted: Some(muted),
            }))
            .await;
    }

    /// Asks the session to stop without waiting. Safe from `Drop`.
    pub fn request_stop(&self) {
        let _ = self.commands.try_send(Command::Stop);
    }

    /// Stops streaming, stops the receiver app when this session launched it, and resolves once
    /// everything is down.
    pub async fn stop(&self) {
        let _ = self.commands.send(Command::Stop).await;
        let mut state = self.state.clone();
        let _ = state.wait_for(SessionState::is_terminal).await;
    }
}

impl Drop for MirrorSession {
    fn drop(&mut self) {
        let _ = self.commands.try_send(Command::Stop);
        // The task finishes on its own after sending STOP; it is not aborted so that STOP goes out.
        self.task.take();
    }
}

async fn stop_app(conn: &Connection, session_id: &str, request_id: u32) {
    let _ = send_req(
        conn,
        PLATFORM_RECEIVER,
        RECEIVER,
        &Request::Stop {
            request_id,
            session_id,
        },
    );
    // Give the writer task a moment to flush before the connection is dropped.
    tokio::time::sleep(Duration::from_millis(150)).await;
}

async fn establish(
    config: &MirrorConfig,
    conn: &mut Connection,
    launched: &mut Option<String>,
) -> Result<(AppSession, bool, u32, cast_streaming::Negotiated), MirrorError> {
    let offer = OfferBuilder {
        video: Some(config.video.clone()),
        audio: config.audio.clone(),
        target_delay_ms: u32::from(config.target_delay_ms),
        adaptive_delay: config.adaptive_delay,
    }
    .build(rand::random_range(1..1_000_000_000))
    .map_err(|e| MirrorError::Streaming(e.to_string()))?;

    let mut ids = 0u32;
    let mut next = || {
        ids += 1;
        ids
    };
    send_req(conn, PLATFORM_RECEIVER, CONNECTION, &Request::Connect)?;
    send_req(
        conn,
        PLATFORM_RECEIVER,
        RECEIVER,
        &Request::GetStatus { request_id: next() },
    )?;

    let mut app: Option<AppSession> = None;
    let mut owned = false;
    let mut asked_launch = false;
    let mut deadline = Instant::now() + config.launch_timeout;
    loop {
        let msg = tokio::select! {
            m = conn.rx.recv() => m,
            () = sleep_until(deadline) => {
                return Err(if app.is_some() {
                    MirrorError::Rejected("no answer to the stream offer".into())
                } else {
                    MirrorError::Session(SessionError::LaunchRefused("no response to launch".into()))
                });
            }
        };
        let Some(msg) = msg else {
            return Err(conn.failure().unwrap_or(SessionError::Closed).into());
        };
        let text = msg.text().unwrap_or_default();
        let incoming = Incoming::parse(text);
        match (msg.namespace.as_str(), incoming.kind.as_str()) {
            (HEARTBEAT, "PING") => {
                send_req(conn, PLATFORM_RECEIVER, HEARTBEAT, &Request::Pong)?;
            }
            (RECEIVER, "RECEIVER_STATUS") if app.is_none() => {
                if let Some(found) = incoming.app(MIRRORING_RECEIVER) {
                    if asked_launch {
                        owned = true;
                        *launched = Some(found.session_id.clone());
                    }
                    send_req(conn, &found.transport_id, CONNECTION, &Request::Connect)?;
                    send(conn, &found.transport_id, WEBRTC, offer.json().to_owned())?;
                    deadline = Instant::now() + config.answer_timeout;
                    app = Some(found);
                } else if !asked_launch {
                    asked_launch = true;
                    send_req(
                        conn,
                        PLATFORM_RECEIVER,
                        RECEIVER,
                        &Request::Launch {
                            request_id: next(),
                            app_id: MIRRORING_RECEIVER,
                        },
                    )?;
                }
            }
            (RECEIVER, "LAUNCH_ERROR") => {
                return Err(
                    SessionError::LaunchRefused(incoming.reason.unwrap_or_default()).into(),
                );
            }
            (CONNECTION, "CLOSE")
                if app
                    .as_ref()
                    .is_some_and(|a| a.transport_id == msg.source_id) =>
            {
                return Err(MirrorError::Rejected(
                    "the receiver closed the connection".into(),
                ));
            }
            (WEBRTC, _)
                if app
                    .as_ref()
                    .is_some_and(|a| a.transport_id == msg.source_id) =>
            {
                if !cast_streaming::offer::is_answer_for(text, offer.seq_num()) {
                    continue;
                }
                let negotiated = accept(&offer, text)?;
                let app = app
                    .take()
                    .ok_or_else(|| MirrorError::Rejected("no receiver app".into()))?;
                return Ok((app, owned, ids, negotiated));
            }
            _ => {}
        }
    }
}

fn accept(offer: &PendingOffer, text: &str) -> Result<cast_streaming::Negotiated, MirrorError> {
    offer
        .accept(text)
        .map_err(|e| MirrorError::Rejected(e.to_string()))
}

#[allow(clippy::too_many_lines)]
async fn run(
    mut est: Established,
    streamer: Arc<Streamer>,
    state: watch::Sender<SessionState>,
    mut commands: mpsc::Receiver<Command>,
    heartbeat_interval: Duration,
    heartbeat_timeout: Duration,
) {
    let mut ticker = interval(heartbeat_interval);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut updates = streamer.subscribe();
    let mut last_rx = Instant::now();
    let mut playing = false;
    let mut stop_sent = false;
    let mut probe: Option<u32> = None;
    let outcome: SessionState = loop {
        tokio::select! {
            msg = est.conn.rx.recv() => {
                let Some(msg) = msg else {
                    break SessionState::Error(est.conn.failure().unwrap_or(SessionError::Closed));
                };
                last_rx = Instant::now();
                let incoming = Incoming::parse(msg.text().unwrap_or_default());
                if incoming.kind != "PING" && incoming.kind != "PONG" {
                    tracing::debug!(
                        "control message {} {}: {}",
                        msg.namespace,
                        msg.source_id,
                        msg.text().unwrap_or_default().chars().take(400).collect::<String>()
                    );
                }
                match (msg.namespace.as_str(), incoming.kind.as_str()) {
                    (HEARTBEAT, "PING") => {
                        let _ = send_req(&est.conn, PLATFORM_RECEIVER, HEARTBEAT, &Request::Pong);
                    }
                    (RECEIVER, "RECEIVER_STATUS") => match incoming.presence(MIRRORING_RECEIVER) {
                        AppPresence::Running => probe = None,
                        AppPresence::Replaced => break SessionState::Stopped,
                        AppPresence::Unlisted => {
                            // A status without applications is also how the device reports a
                            // volume change. Only the answer to our own GET_STATUS settles it.
                            if probe.is_some() && incoming.request_id == probe {
                                break SessionState::Stopped;
                            }
                            if probe.is_none() {
                                est.ids += 1;
                                probe = Some(est.ids);
                                let _ = send_req(&est.conn, PLATFORM_RECEIVER, RECEIVER, &Request::GetStatus { request_id: est.ids });
                            }
                        }
                    },
                    (CONNECTION, "CLOSE") if msg.source_id == est.app.transport_id => {
                        break SessionState::Stopped;
                    }
                    _ => {}
                }
            }
            cmd = commands.recv() => match cmd {
                None | Some(Command::Stop) => {
                    if est.owned {
                        est.ids += 1;
                        let _ = send_req(&est.conn, PLATFORM_RECEIVER, RECEIVER, &Request::Stop {
                            request_id: est.ids,
                            session_id: &est.app.session_id,
                        });
                        stop_sent = true;
                        let _ = timeout(Duration::from_millis(500), est.conn.rx.recv()).await;
                    }
                    break SessionState::Stopped;
                }
                Some(Command::Volume(change)) => {
                    est.ids += 1;
                    let _ = send_req(&est.conn, PLATFORM_RECEIVER, RECEIVER, &Request::SetVolume {
                        request_id: est.ids,
                        volume: change,
                    });
                }
            },
            changed = updates.changed() => {
                if changed.is_err() {
                    break SessionState::Error(SessionError::Closed);
                }
                let snapshot = updates.borrow().clone();
                if let Some(reason) = snapshot.ended {
                    break match reason {
                        EndReason::Shutdown => SessionState::Stopped,
                        EndReason::ReceiverSilent => SessionState::Error(SessionError::HeartbeatTimeout(Duration::from_secs(10))),
                        EndReason::SocketError => SessionState::Error(SessionError::Protocol("streaming socket failed".into())),
                    };
                }
                if !playing && snapshot.video.is_some_and(|v| v.acked_frame >= 0) {
                    playing = true;
                    let _ = state.send(SessionState::Playing);
                }
            }
            _ = ticker.tick() => {
                if last_rx.elapsed() > heartbeat_timeout {
                    break SessionState::Error(SessionError::HeartbeatTimeout(heartbeat_timeout));
                }
                let _ = send_req(&est.conn, PLATFORM_RECEIVER, HEARTBEAT, &Request::Ping);
            }
        }
    };
    if est.owned && !stop_sent && matches!(outcome, SessionState::Error(_)) {
        est.ids += 1;
        let _ = send_req(
            &est.conn,
            PLATFORM_RECEIVER,
            RECEIVER,
            &Request::Stop {
                request_id: est.ids,
                session_id: &est.app.session_id,
            },
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    streamer.stop().await;
    let _ = state.send(outcome);
}
