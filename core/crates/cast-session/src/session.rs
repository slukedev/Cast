//! The session actor: one task owns the connection and publishes [`SessionState`].

use std::{net::Ipv4Addr, sync::Arc, time::Duration};

use cast_proto::{
    CastMessage,
    namespace::{
        CONNECTION, DEFAULT_MEDIA_RECEIVER, HEARTBEAT, MEDIA, PLATFORM_RECEIVER, RECEIVER,
        SENDER_ID,
    },
    payload::{AppPresence, AppSession, Incoming, MediaInfo, Request, VolumeChange},
};
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, MissedTickBehavior, interval, sleep, sleep_until, timeout},
};

use crate::{
    channel::{Connection, PinPolicy},
    error::SessionError,
    state::{Backoff, SessionState},
};

/// Live streams versus files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    /// Endless stream with no seeking.
    Live,
    /// Finite media.
    Buffered,
}

/// Everything needed to run a session.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// Device address.
    pub host: Ipv4Addr,
    /// Device TLS port.
    pub port: u16,
    /// Certificate policy.
    pub pin: PinPolicy,
    /// URL the device should fetch.
    pub media_url: String,
    /// MIME type of `media_url`.
    pub content_type: String,
    /// Live or buffered.
    pub stream_kind: StreamKind,
    /// Time allowed for TCP plus TLS.
    pub connect_timeout: Duration,
    /// Interval between heartbeat pings.
    pub heartbeat_interval: Duration,
    /// Silence after which the connection is considered dead.
    pub heartbeat_timeout: Duration,
    /// Time allowed for launch and load replies.
    pub step_timeout: Duration,
    /// Time the device gets to answer after [`SessionHandle::probe`], for example after wake.
    pub probe_timeout: Duration,
    /// Reconnect policy.
    pub backoff: Backoff,
}

impl SessionConfig {
    /// Defaults matching Chrome's behavior: 5 s pings, 15 s silence limit.
    pub fn new(
        host: Ipv4Addr,
        port: u16,
        media_url: impl Into<String>,
        content_type: impl Into<String>,
    ) -> Self {
        Self {
            host,
            port,
            pin: PinPolicy::TrustOnFirstUse,
            media_url: media_url.into(),
            content_type: content_type.into(),
            stream_kind: StreamKind::Live,
            connect_timeout: Duration::from_secs(8),
            heartbeat_interval: Duration::from_secs(5),
            heartbeat_timeout: Duration::from_secs(15),
            step_timeout: Duration::from_secs(30),
            probe_timeout: Duration::from_secs(3),
            backoff: Backoff::default(),
        }
    }
}

#[derive(Debug)]
enum Command {
    Volume(VolumeChange),
    Play,
    Pause,
    Stop,
    Reload(String),
    Probe,
}

/// Control surface for a running session.
#[derive(Debug, Clone)]
pub struct SessionHandle {
    commands: mpsc::Sender<Command>,
    state: watch::Receiver<SessionState>,
    fingerprint: watch::Receiver<Option<[u8; 32]>>,
}

impl SessionHandle {
    /// Latest state.
    pub fn state(&self) -> SessionState {
        self.state.borrow().clone()
    }

    /// SHA-256 of the device certificate seen on the latest connection, for pinning.
    pub fn fingerprint(&self) -> Option<[u8; 32]> {
        *self.fingerprint.borrow()
    }

    /// A receiver that wakes on every state change.
    pub fn subscribe(&self) -> watch::Receiver<SessionState> {
        self.state.clone()
    }

    /// Sets the device volume, clamped to 0.0..=1.0.
    pub async fn set_volume(&self, level: f32) {
        let level = if level.is_finite() {
            level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let _ = self
            .commands
            .send(Command::Volume(VolumeChange {
                level: Some(level),
                muted: None,
            }))
            .await;
    }

    /// Mutes or unmutes the device.
    pub async fn set_muted(&self, muted: bool) {
        let _ = self
            .commands
            .send(Command::Volume(VolumeChange {
                level: None,
                muted: Some(muted),
            }))
            .await;
    }

    /// Resumes playback.
    pub async fn play(&self) {
        let _ = self.commands.send(Command::Play).await;
    }

    /// Pauses playback.
    pub async fn pause(&self) {
        let _ = self.commands.send(Command::Pause).await;
    }

    /// Points the session at a new media URL and loads it, keeping the receiver app and, for
    /// buffered media, the playback position. Used when the local server moved to another
    /// interface. The URL is also used for later reconnects.
    pub async fn reload(&self, media_url: String) {
        let _ = self.commands.send(Command::Reload(media_url)).await;
    }

    /// Checks the connection now: sends a ping and fails the connection (which then reconnects)
    /// if nothing at all arrives within `probe_timeout`. Call after wake or a network change
    /// instead of waiting out the heartbeat timeout.
    pub async fn probe(&self) {
        let _ = self.commands.send(Command::Probe).await;
    }

    /// Asks the session to stop without waiting. Safe from `Drop` and other sync contexts.
    pub fn request_stop(&self) {
        let _ = self.commands.try_send(Command::Stop);
    }

    /// Stops the receiver app and ends the session. Resolves once the actor has finished.
    pub async fn stop(&self) {
        let _ = self.commands.send(Command::Stop).await;
        let mut state = self.state.clone();
        let _ = state.wait_for(SessionState::is_terminal).await;
    }
}

/// Starts a session task and returns its handle. The task ends in a terminal state.
pub fn spawn(config: SessionConfig) -> SessionHandle {
    let (commands, rx) = mpsc::channel(16);
    let (state_tx, state) = watch::channel(SessionState::Idle);
    let (pin_tx, fingerprint) = watch::channel(None);
    let state_tx = Arc::new(state_tx);
    let task = tokio::spawn(run(config, rx, state_tx.clone(), pin_tx));
    tokio::spawn(supervise(task, state_tx));
    SessionHandle {
        commands,
        state,
        fingerprint,
    }
}

/// Publishes a terminal error if the session task dies abnormally, so observers never wait on a
/// state that will not change again.
async fn supervise(task: tokio::task::JoinHandle<()>, state: Arc<watch::Sender<SessionState>>) {
    if let Err(e) = task.await
        && !e.is_cancelled()
    {
        tracing::error!("session task failed: {e}");
        state.send_modify(|current| {
            if !current.is_terminal() {
                *current = SessionState::Error(SessionError::Protocol("internal failure".into()));
            }
        });
    }
}

enum Outcome {
    Stopped,
    Failed(SessionError),
}

/// What survives from one connection attempt to the next.
struct Memory {
    url: String,
    pin: PinPolicy,
    /// Session id of the receiver app this session launched, the only one it may stop.
    launched: Option<String>,
    attempt: u32,
    position: Option<f64>,
}

async fn run(
    config: SessionConfig,
    mut commands: mpsc::Receiver<Command>,
    state: Arc<watch::Sender<SessionState>>,
    fingerprint: watch::Sender<Option<[u8; 32]>>,
) {
    let mut memory = Memory {
        url: config.media_url.clone(),
        pin: config.pin,
        launched: None,
        attempt: 0,
        position: None,
    };
    loop {
        let _ = state.send(SessionState::Connecting {
            attempt: memory.attempt,
        });
        match connection_once(&config, &mut commands, &state, &fingerprint, &mut memory).await {
            Outcome::Stopped => {
                let _ = state.send(SessionState::Stopped);
                return;
            }
            Outcome::Failed(err) => {
                memory.attempt += 1;
                let delay = err
                    .is_retryable()
                    .then(|| {
                        config
                            .backoff
                            .delay_jittered(memory.attempt, rand::random::<f64>())
                    })
                    .flatten();
                let Some(delay) = delay else {
                    let _ = state.send(SessionState::Error(err));
                    return;
                };
                tracing::info!(
                    "session dropped ({err}); retry {} in {delay:?}",
                    memory.attempt
                );
                let _ = state.send(SessionState::Connecting {
                    attempt: memory.attempt,
                });
                let wake = sleep(delay);
                tokio::pin!(wake);
                loop {
                    tokio::select! {
                        () = &mut wake => break,
                        cmd = commands.recv() => match cmd {
                            Some(Command::Stop) | None => {
                                let _ = state.send(SessionState::Stopped);
                                return;
                            }
                            Some(Command::Reload(url)) => memory.url = url,
                            Some(_) => {}
                        }
                    }
                }
            }
        }
    }
}

struct Ids(u32);
impl Ids {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_add(1);
        self.0
    }
}

fn send_json(
    conn: &Connection,
    dest: &str,
    ns: &str,
    req: &Request<'_>,
) -> Result<(), SessionError> {
    let body =
        cast_proto::payload::to_json(req).map_err(|e| SessionError::Protocol(e.to_string()))?;
    conn.tx
        .try_send(CastMessage::json(SENDER_ID, dest, ns, body))
        .map_err(|_| conn.failure().unwrap_or(SessionError::Closed))
}

#[derive(PartialEq, Eq)]
enum Phase {
    AwaitStatus,
    AwaitLaunch,
    AwaitLoad,
    Active,
}

/// Connects, staying responsive to `Stop` and `Reload` while the handshake is in flight.
async fn connect(
    config: &SessionConfig,
    commands: &mut mpsc::Receiver<Command>,
    memory: &mut Memory,
) -> Result<Connection, Outcome> {
    let attempt = Connection::connect(config.host, config.port, memory.pin, config.connect_timeout);
    tokio::pin!(attempt);
    loop {
        tokio::select! {
            result = &mut attempt => return result.map_err(Outcome::Failed),
            cmd = commands.recv() => match cmd {
                Some(Command::Stop) | None => return Err(Outcome::Stopped),
                Some(Command::Reload(url)) => memory.url = url,
                Some(_) => {}
            }
        }
    }
}

#[allow(clippy::too_many_lines)]
async fn connection_once(
    config: &SessionConfig,
    commands: &mut mpsc::Receiver<Command>,
    state: &watch::Sender<SessionState>,
    fingerprint: &watch::Sender<Option<[u8; 32]>>,
    memory: &mut Memory,
) -> Outcome {
    let mut conn = match connect(config, commands, memory).await {
        Ok(c) => c,
        Err(outcome) => return outcome,
    };
    memory.pin = PinPolicy::Pinned(conn.fingerprint);
    let mut ids = Ids(0);
    let mut app: Option<AppSession> = None;
    let mut media_session: Option<i64> = None;
    let mut probe: Option<u32> = None;
    let mut phase = Phase::AwaitStatus;
    let mut last_rx = Instant::now();
    let mut step_deadline = Instant::now() + config.step_timeout;
    let mut ticker = interval(config.heartbeat_interval);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut probe_deadline: Option<Instant> = None;

    macro_rules! tx {
        ($dest:expr, $ns:expr, $req:expr) => {
            if let Err(e) = send_json(&conn, $dest, $ns, &$req) {
                return Outcome::Failed(e);
            }
        };
    }
    macro_rules! load {
        ($transport:expr) => {{
            let media = MediaInfo {
                content_id: &memory.url,
                content_type: &config.content_type,
                stream_type: if config.stream_kind == StreamKind::Live {
                    "LIVE"
                } else {
                    "BUFFERED"
                },
            };
            let current_time = (config.stream_kind == StreamKind::Buffered)
                .then_some(memory.position)
                .flatten();
            tx!(
                $transport,
                MEDIA,
                Request::Load {
                    request_id: ids.next(),
                    autoplay: true,
                    media,
                    current_time
                }
            );
        }};
    }

    let _ = state.send(SessionState::Launching);
    tx!(PLATFORM_RECEIVER, CONNECTION, Request::Connect);
    tx!(
        PLATFORM_RECEIVER,
        RECEIVER,
        Request::GetStatus {
            request_id: ids.next()
        }
    );

    loop {
        tokio::select! {
            msg = conn.rx.recv() => {
                let Some(msg) = msg else {
                    return Outcome::Failed(conn.failure().unwrap_or(SessionError::Closed));
                };
                last_rx = Instant::now();
                probe_deadline = None;
                let incoming = Incoming::parse(msg.text().unwrap_or_default());
                let from_app = app.as_ref().is_some_and(|a| a.transport_id == msg.source_id);
                match (msg.namespace.as_str(), incoming.kind.as_str()) {
                    (HEARTBEAT, "PING") => tx!(PLATFORM_RECEIVER, HEARTBEAT, Request::Pong),
                    (RECEIVER, "RECEIVER_STATUS") => {
                        // Only a peer that answers like a Cast receiver gets its certificate
                        // reported for pinning.
                        fingerprint.send_if_modified(|current| {
                            let changed = *current != Some(conn.fingerprint);
                            *current = Some(conn.fingerprint);
                            changed
                        });
                        match phase {
                        Phase::AwaitStatus | Phase::AwaitLaunch => {
                            if let Some(found) = incoming.app(DEFAULT_MEDIA_RECEIVER) {
                                if phase == Phase::AwaitLaunch {
                                    memory.launched = Some(found.session_id.clone());
                                }
                                tx!(&found.transport_id, CONNECTION, Request::Connect);
                                load!(&found.transport_id);
                                app = Some(found);
                                phase = Phase::AwaitLoad;
                                step_deadline = Instant::now() + config.step_timeout;
                                let _ = state.send(SessionState::Loaded);
                            } else if phase == Phase::AwaitStatus {
                                tx!(PLATFORM_RECEIVER, RECEIVER, Request::Launch { request_id: ids.next(), app_id: DEFAULT_MEDIA_RECEIVER });
                                phase = Phase::AwaitLaunch;
                                step_deadline = Instant::now() + config.step_timeout;
                            }
                        }
                        _ => match incoming.presence(DEFAULT_MEDIA_RECEIVER) {
                            AppPresence::Running => probe = None,
                            _ if app.is_none() => {}
                            AppPresence::Replaced => return Outcome::Stopped,
                            AppPresence::Unlisted => {
                                if probe.is_some() && incoming.request_id == probe {
                                    return Outcome::Stopped;
                                }
                                if probe.is_none() {
                                    let id = ids.next();
                                    probe = Some(id);
                                    tx!(PLATFORM_RECEIVER, RECEIVER, Request::GetStatus { request_id: id });
                                }
                            }
                        },
                        }
                    }
                    (RECEIVER, "LAUNCH_ERROR") => {
                        return Outcome::Failed(SessionError::LaunchRefused(incoming.reason.unwrap_or_default()));
                    }
                    (MEDIA, "LOAD_FAILED" | "LOAD_CANCELLED" | "INVALID_REQUEST") if from_app => {
                        return Outcome::Failed(SessionError::PlaybackFailed(incoming.reason.unwrap_or(incoming.kind)));
                    }
                    (MEDIA, "MEDIA_STATUS") if from_app => {
                        if let Some((player, id)) = incoming.player_state() {
                            if let Some(next) = SessionState::from_player_state(&player) {
                                media_session = Some(id);
                                if let Some(t) = incoming.current_time() {
                                    memory.position = Some(t);
                                }
                                phase = Phase::Active;
                                memory.attempt = 0;
                                let _ = state.send(next);
                            } else if player == "IDLE" {
                                match incoming.idle_reason().as_deref() {
                                    Some("ERROR") => return Outcome::Failed(SessionError::PlaybackFailed("receiver error".into())),
                                    Some("FINISHED" | "CANCELLED" | "INTERRUPTED") if phase == Phase::Active => return Outcome::Stopped,
                                    _ => {}
                                }
                            }
                        }
                    }
                    (CONNECTION, "CLOSE") => {
                        return if from_app {
                            Outcome::Stopped
                        } else {
                            Outcome::Failed(SessionError::Closed)
                        };
                    }
                    _ => {}
                }
            }
            cmd = commands.recv() => match cmd {
                None => return Outcome::Stopped,
                Some(Command::Stop) => {
                    if let Some(a) = &app {
                        if memory.launched.as_deref() == Some(a.session_id.as_str()) {
                            tx!(PLATFORM_RECEIVER, RECEIVER, Request::Stop { request_id: ids.next(), session_id: &a.session_id });
                        } else if let Some(id) = media_session {
                            tx!(&a.transport_id, MEDIA, Request::StopMedia { request_id: ids.next(), media_session_id: id });
                        }
                        let _ = timeout(Duration::from_millis(500), conn.rx.recv()).await;
                    }
                    return Outcome::Stopped;
                }
                Some(Command::Volume(change)) => tx!(PLATFORM_RECEIVER, RECEIVER, Request::SetVolume { request_id: ids.next(), volume: change }),
                Some(Command::Play) => if let (Some(a), Some(id)) = (&app, media_session) {
                    tx!(&a.transport_id, MEDIA, Request::Play { request_id: ids.next(), media_session_id: id });
                },
                Some(Command::Pause) => if let (Some(a), Some(id)) = (&app, media_session) {
                    tx!(&a.transport_id, MEDIA, Request::Pause { request_id: ids.next(), media_session_id: id });
                },
                Some(Command::Probe) => {
                    tx!(PLATFORM_RECEIVER, HEARTBEAT, Request::Ping);
                    probe_deadline.get_or_insert(Instant::now() + config.probe_timeout);
                }
                Some(Command::Reload(url)) => {
                    memory.url = url;
                    if let Some(a) = &app {
                        let transport = a.transport_id.clone();
                        load!(&transport);
                        phase = Phase::AwaitLoad;
                        step_deadline = Instant::now() + config.step_timeout;
                    }
                }
            },
            () = sleep_until(step_deadline), if phase != Phase::Active => {
                return Outcome::Failed(match phase {
                    Phase::AwaitLoad => SessionError::PlaybackFailed("no response to load".into()),
                    _ => SessionError::LaunchRefused("no response to launch".into()),
                });
            }
            () = sleep_until(probe_deadline.unwrap_or_else(Instant::now)), if probe_deadline.is_some() => {
                return Outcome::Failed(SessionError::HeartbeatTimeout(config.probe_timeout));
            }
            _ = ticker.tick() => {
                if last_rx.elapsed() > config.heartbeat_timeout {
                    return Outcome::Failed(SessionError::HeartbeatTimeout(config.heartbeat_timeout));
                }
                tx!(PLATFORM_RECEIVER, HEARTBEAT, Request::Ping);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_panicking_session_task_ends_in_a_terminal_error() {
        let (state_tx, mut state) = watch::channel(SessionState::Playing);
        let state_tx = Arc::new(state_tx);
        let task = tokio::spawn(async {
            #[allow(clippy::panic)]
            {
                panic!("boom");
            }
        });
        supervise(task, state_tx).await;
        assert!(state.wait_for(SessionState::is_terminal).await.is_ok());
        assert!(matches!(
            &*state.borrow(),
            SessionState::Error(SessionError::Protocol(_))
        ));
    }

    #[tokio::test]
    async fn a_normal_exit_leaves_the_state_alone() {
        let (state_tx, state) = watch::channel(SessionState::Stopped);
        let task = tokio::spawn(async {});
        supervise(task, Arc::new(state_tx)).await;
        assert_eq!(*state.borrow(), SessionState::Stopped);
    }
}
