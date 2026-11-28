//! End-to-end session tests against an in-process fake Cast device speaking TLS.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![allow(clippy::too_many_lines)]

use std::{
    net::Ipv4Addr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use bytes::BytesMut;
use cast_proto::{
    CastMessage, FrameCodec,
    namespace::{CONNECTION, HEARTBEAT, MEDIA, RECEIVER},
    payload::Incoming,
};
use cast_session::{PinPolicy, SessionConfig, SessionError, SessionState, spawn};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::mpsc,
};
use tokio_rustls::TlsAcceptor;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Script {
    Normal,
    RefuseLaunch,
    GoSilent,
    /// Sends a frame whose body is not protobuf right after the handshake.
    Garbage,
    /// Declares a frame far above the 64 KiB cap.
    Oversize,
    /// Plays, then closes the socket.
    DropAfterPlaying,
    /// Answers correctly but one byte at a time.
    Drip(Duration),
    /// A receiver app is already running; no LAUNCH is expected.
    ReuseApp,
    /// Plays, then closes the virtual connection of the app.
    AppCloses,
    /// Finishes playback right after the first `MEDIA_STATUS`.
    Finishes,
    /// Reports a media error after loading.
    PlayerError,
    /// Plays, then goes completely silent without closing the socket.
    MuteAfterPlaying,
}

struct FakeDevice {
    port: u16,
    fingerprints: Vec<[u8; 32]>,
    seen: mpsc::UnboundedReceiver<(String, String)>,
    loads: mpsc::UnboundedReceiver<String>,
    connections: Arc<AtomicUsize>,
}

impl FakeDevice {
    fn fingerprint(&self) -> [u8; 32] {
        self.fingerprints[0]
    }
}

fn reply(namespace: &str, dest: &str, body: &str) -> CastMessage {
    CastMessage::json("receiver-0", dest, namespace, body)
}

fn app_reply(namespace: &str, body: &str) -> CastMessage {
    CastMessage::json("transport-1", "sender-0", namespace, body)
}

fn acceptor_for(cert: &rcgen::CertifiedKey<rcgen::KeyPair>) -> TlsAcceptor {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.cert.der().clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der())),
        )
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

async fn write_frame<W: AsyncWriteExt + Unpin>(
    tls: &mut W,
    msg: &CastMessage,
    drip: Option<Duration>,
) -> bool {
    let mut frame = BytesMut::new();
    FrameCodec::encode(msg, &mut frame).unwrap();
    if let Some(gap) = drip {
        for byte in &frame {
            if tls.write_all(&[*byte]).await.is_err() || tls.flush().await.is_err() {
                return false;
            }
            tokio::time::sleep(gap).await;
        }
        true
    } else {
        tls.write_all(&frame).await.is_ok()
    }
}

async fn start_device(script: Script) -> FakeDevice {
    start_device_with(move |_| script, 1).await
}

/// `plan` picks the script per connection (0 based). `certs` certificates are generated and
/// handed out in rotation, one per connection.
async fn start_device_with(
    plan: impl Fn(usize) -> Script + Send + Sync + 'static,
    certs: usize,
) -> FakeDevice {
    let keys: Vec<_> = (0..certs)
        .map(|_| rcgen::generate_simple_self_signed(vec!["cast.local".into()]).unwrap())
        .collect();
    let fingerprints = keys
        .iter()
        .map(|k| <[u8; 32]>::from(Sha256::digest(k.cert.der().as_ref())))
        .collect();
    let acceptors: Vec<_> = keys.iter().map(acceptor_for).collect();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (seen_tx, seen) = mpsc::unbounded_channel();
    let (load_tx, loads) = mpsc::unbounded_channel();
    let connections = Arc::new(AtomicUsize::new(0));
    let counter = connections.clone();
    let plan = Arc::new(plan);

    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let index = counter.fetch_add(1, Ordering::SeqCst);
            let script = plan(index);
            let acceptor = acceptors[index % acceptors.len()].clone();
            let seen_tx = seen_tx.clone();
            let load_tx = load_tx.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let drip = if let Script::Drip(gap) = script {
                    Some(gap)
                } else {
                    None
                };
                match script {
                    Script::Garbage => {
                        let _ = tls.write_all(&[0, 0, 0, 3, 0xff, 0xff, 0xff]).await;
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        return;
                    }
                    Script::Oversize => {
                        let _ = tls.write_all(&(10_000_000u32).to_be_bytes()).await;
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        return;
                    }
                    _ => {}
                }
                let mut buf = BytesMut::new();
                let mut muted = false;
                loop {
                    loop {
                        let msg = match FrameCodec::decode(&mut buf) {
                            Ok(Some(m)) => m,
                            Ok(None) => break,
                            Err(_) => return,
                        };
                        let body = Incoming::parse(msg.text().unwrap_or_default());
                        let _ = seen_tx.send((msg.namespace.clone(), body.kind.clone()));
                        if body.kind == "LOAD" {
                            let _ = load_tx.send(msg.text().unwrap_or_default().to_owned());
                        }
                        let rid = body.request_id.unwrap_or(0);
                        let app_json = r#"{"appId":"CC1AD845","sessionId":"sess-1","transportId":"transport-1"}"#;
                        let status = |apps: &str| {
                            format!(
                                r#"{{"type":"RECEIVER_STATUS","requestId":{rid},"status":{{"applications":[{apps}],"volume":{{"level":1.0,"muted":false}}}}}}"#
                            )
                        };
                        let mut out: Vec<CastMessage> = Vec::new();
                        match (msg.namespace.as_str(), body.kind.as_str(), script) {
                            (_, _, Script::GoSilent) => {}
                            _ if muted => {}
                            (HEARTBEAT, "PING", _) => out.push(reply(HEARTBEAT, &msg.source_id, r#"{"type":"PONG"}"#)),
                            (RECEIVER, "GET_STATUS", Script::ReuseApp) => {
                                out.push(reply(RECEIVER, &msg.source_id, &status(app_json)));
                            }
                            (RECEIVER, "GET_STATUS", _) => out.push(reply(RECEIVER, &msg.source_id, &status(""))),
                            (RECEIVER, "LAUNCH", Script::RefuseLaunch) => out.push(reply(
                                RECEIVER,
                                &msg.source_id,
                                r#"{"type":"LAUNCH_ERROR","reason":"NOT_ALLOWED"}"#,
                            )),
                            (RECEIVER, "LAUNCH", _) => {
                                out.push(reply(RECEIVER, &msg.source_id, &status(app_json)));
                            }
                            (MEDIA, "LOAD", Script::PlayerError) => out.push(app_reply(
                                MEDIA,
                                r#"{"type":"MEDIA_STATUS","status":[{"mediaSessionId":1,"playerState":"IDLE","idleReason":"ERROR"}]}"#,
                            )),
                            (MEDIA, "LOAD", Script::Finishes) => {
                                out.push(app_reply(
                                    MEDIA,
                                    r#"{"type":"MEDIA_STATUS","status":[{"mediaSessionId":1,"playerState":"PLAYING","currentTime":1.5}]}"#,
                                ));
                                out.push(app_reply(
                                    MEDIA,
                                    r#"{"type":"MEDIA_STATUS","status":[{"mediaSessionId":1,"playerState":"IDLE","idleReason":"FINISHED"}]}"#,
                                ));
                            }
                            (MEDIA, "LOAD", _) => {
                                out.push(app_reply(
                                    MEDIA,
                                    r#"{"type":"MEDIA_STATUS","status":[{"mediaSessionId":1,"playerState":"PLAYING","currentTime":42.0}]}"#,
                                ));
                                if script == Script::AppCloses {
                                    out.push(CastMessage::json(
                                        "transport-1",
                                        "sender-0",
                                        CONNECTION,
                                        r#"{"type":"CLOSE"}"#,
                                    ));
                                }
                            }
                            _ => {}
                        }
                        if script == Script::MuteAfterPlaying && body.kind == "LOAD" {
                            muted = true;
                        }
                        let dropping = script == Script::DropAfterPlaying && body.kind == "LOAD";
                        for m in &out {
                            if !write_frame(&mut tls, m, drip).await {
                                return;
                            }
                        }
                        if dropping {
                            let _ = tls.shutdown().await;
                            return;
                        }
                    }
                    match tls.read_buf(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(_) => {}
                    }
                }
            });
        }
    });
    FakeDevice {
        port,
        fingerprints,
        seen,
        loads,
        connections,
    }
}

fn config(device: &FakeDevice) -> SessionConfig {
    let mut c = SessionConfig::new(
        Ipv4Addr::LOCALHOST,
        device.port,
        "http://192.0.2.1:9/t/index.m3u8",
        "application/x-mpegURL",
    );
    c.heartbeat_interval = Duration::from_millis(50);
    c.heartbeat_timeout = Duration::from_millis(400);
    c.step_timeout = Duration::from_secs(2);
    c.backoff.max_attempts = 1;
    c.backoff.base = Duration::from_millis(10);
    c
}

async fn wait_for(
    handle: &cast_session::SessionHandle,
    want: impl Fn(&SessionState) -> bool,
) -> SessionState {
    let mut rx = handle.subscribe();
    tokio::time::timeout(Duration::from_secs(5), rx.wait_for(|s| want(s)))
        .await
        .expect("state reached in time")
        .unwrap()
        .clone()
}

#[tokio::test]
async fn launches_the_receiver_loads_the_stream_and_plays() {
    let mut device = start_device(Script::Normal).await;
    let handle = spawn(config(&device));
    assert_eq!(
        wait_for(&handle, |s| *s == SessionState::Playing).await,
        SessionState::Playing
    );

    let mut kinds = Vec::new();
    while let Ok(item) = device.seen.try_recv() {
        kinds.push(item.1);
    }
    let launch = kinds.iter().position(|k| k == "LAUNCH").unwrap();
    let load = kinds.iter().position(|k| k == "LOAD").unwrap();
    assert!(launch < load);
    handle.stop().await;
    assert_eq!(handle.state(), SessionState::Stopped);
}

#[tokio::test]
async fn answers_heartbeats_while_playing() {
    let mut device = start_device(Script::Normal).await;
    let handle = spawn(config(&device));
    wait_for(&handle, |s| *s == SessionState::Playing).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut pings = 0;
    while let Ok((ns, kind)) = device.seen.try_recv() {
        pings += usize::from(ns == HEARTBEAT && kind == "PING");
    }
    assert!(pings >= 2, "expected periodic pings, saw {pings}");
    handle.stop().await;
}

#[tokio::test]
async fn pinned_certificate_mismatch_is_fatal() {
    let device = start_device(Script::Normal).await;
    let mut cfg = config(&device);
    cfg.pin = PinPolicy::Pinned([7; 32]);
    let handle = spawn(cfg);
    assert_eq!(
        wait_for(&handle, SessionState::is_terminal).await,
        SessionState::Error(SessionError::PinMismatch)
    );
}

#[tokio::test]
async fn matching_pin_is_accepted() {
    let device = start_device(Script::Normal).await;
    let mut cfg = config(&device);
    cfg.pin = PinPolicy::Pinned(device.fingerprint());
    let handle = spawn(cfg);
    wait_for(&handle, |s| *s == SessionState::Playing).await;
    handle.stop().await;
}

#[tokio::test]
async fn refused_launch_is_reported_without_retrying() {
    let device = start_device(Script::RefuseLaunch).await;
    let handle = spawn(config(&device));
    let state = wait_for(&handle, SessionState::is_terminal).await;
    assert_eq!(
        state,
        SessionState::Error(SessionError::LaunchRefused("NOT_ALLOWED".into()))
    );
}

#[tokio::test]
async fn silent_device_times_out_after_retries() {
    let device = start_device(Script::GoSilent).await;
    let handle = spawn(config(&device));
    let state = wait_for(&handle, SessionState::is_terminal).await;
    assert!(
        matches!(
            state,
            SessionState::Error(SessionError::HeartbeatTimeout(_))
        ),
        "{state:?}"
    );
}

#[tokio::test]
async fn unreachable_device_ends_in_error() {
    let mut cfg = SessionConfig::new(Ipv4Addr::LOCALHOST, 1, "http://x/", "video/mp4");
    cfg.backoff.max_attempts = 1;
    cfg.backoff.base = Duration::from_millis(10);
    let handle = spawn(cfg);
    let state = wait_for(&handle, SessionState::is_terminal).await;
    assert!(
        matches!(state, SessionState::Error(SessionError::Unreachable(_))),
        "{state:?}"
    );
}

fn retrying(device: &FakeDevice) -> SessionConfig {
    let mut c = config(device);
    c.backoff.max_attempts = 3;
    c.heartbeat_timeout = Duration::from_secs(3);
    c
}

fn drain(device: &mut FakeDevice) -> Vec<(String, String)> {
    let mut out = Vec::new();
    while let Ok(item) = device.seen.try_recv() {
        out.push(item);
    }
    out
}

#[tokio::test]
async fn garbage_frames_end_as_a_protocol_error() {
    let device = start_device(Script::Garbage).await;
    let handle = spawn(config(&device));
    let state = wait_for(&handle, SessionState::is_terminal).await;
    assert!(
        matches!(state, SessionState::Error(SessionError::Protocol(_))),
        "{state:?}"
    );
    assert!(
        device.connections.load(Ordering::SeqCst) >= 2,
        "a protocol error is retried"
    );
}

#[tokio::test]
async fn oversize_frames_are_refused_without_buffering_them() {
    let device = start_device(Script::Oversize).await;
    let handle = spawn(config(&device));
    let state = wait_for(&handle, SessionState::is_terminal).await;
    assert!(
        matches!(&state, SessionState::Error(SessionError::Protocol(m)) if m.contains("exceeds")),
        "{state:?}"
    );
}

#[tokio::test]
async fn a_dropped_connection_is_re_established_and_playback_resumes() {
    let device = start_device_with(
        |n| {
            if n == 0 {
                Script::DropAfterPlaying
            } else {
                Script::Normal
            }
        },
        1,
    )
    .await;
    let handle = spawn(retrying(&device));
    tokio::time::timeout(Duration::from_secs(5), async {
        while !(device.connections.load(Ordering::SeqCst) >= 2
            && handle.state() == SessionState::Playing)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("reconnected and playing again");
    handle.stop().await;
}

#[tokio::test]
async fn a_certificate_that_changes_mid_session_is_fatal() {
    let device = start_device_with(
        |n| {
            if n == 0 {
                Script::DropAfterPlaying
            } else {
                Script::Normal
            }
        },
        2,
    )
    .await;
    let handle = spawn(retrying(&device));
    let state = wait_for(&handle, SessionState::is_terminal).await;
    assert_eq!(state, SessionState::Error(SessionError::PinMismatch));
    assert_eq!(handle.fingerprint(), Some(device.fingerprints[0]));
}

#[tokio::test]
async fn slow_peers_that_drip_bytes_still_work() {
    let device = start_device(Script::Drip(Duration::from_millis(1))).await;
    let mut cfg = config(&device);
    cfg.heartbeat_timeout = Duration::from_secs(5);
    cfg.step_timeout = Duration::from_secs(15);
    cfg.heartbeat_interval = Duration::from_secs(1);
    let handle = spawn(cfg);
    wait_for(&handle, |s| *s == SessionState::Playing).await;
    handle.stop().await;
}

#[tokio::test]
async fn an_already_running_receiver_is_reused_and_not_stopped() {
    let mut device = start_device(Script::ReuseApp).await;
    let handle = spawn(config(&device));
    wait_for(&handle, |s| *s == SessionState::Playing).await;
    handle.stop().await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let seen = drain(&mut device);
    assert!(!seen.iter().any(|(_, k)| k == "LAUNCH"));
    assert!(
        !seen.iter().any(|(ns, k)| ns == RECEIVER && k == "STOP"),
        "never stop an app we did not start"
    );
    assert!(seen.iter().any(|(ns, k)| ns == MEDIA && k == "STOP"));
}

#[tokio::test]
async fn the_app_we_launched_is_stopped() {
    let mut device = start_device(Script::Normal).await;
    let handle = spawn(config(&device));
    wait_for(&handle, |s| *s == SessionState::Playing).await;
    handle.stop().await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let seen = drain(&mut device);
    assert!(seen.iter().any(|(ns, k)| ns == RECEIVER && k == "STOP"));
}

#[tokio::test]
async fn the_app_closing_its_connection_ends_the_session() {
    let device = start_device(Script::AppCloses).await;
    let handle = spawn(config(&device));
    assert_eq!(
        wait_for(&handle, SessionState::is_terminal).await,
        SessionState::Stopped
    );
}

#[tokio::test]
async fn finished_playback_stops_and_player_errors_fail() {
    let device = start_device(Script::Finishes).await;
    let handle = spawn(config(&device));
    assert_eq!(
        wait_for(&handle, SessionState::is_terminal).await,
        SessionState::Stopped
    );

    let device = start_device(Script::PlayerError).await;
    let handle = spawn(config(&device));
    assert!(matches!(
        wait_for(&handle, SessionState::is_terminal).await,
        SessionState::Error(SessionError::PlaybackFailed(_))
    ));
}

#[tokio::test]
async fn stop_interrupts_a_connect_that_never_completes() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((tcp, _)) = listener.accept().await {
            held.push(tcp);
        }
    });
    let mut cfg = SessionConfig::new(Ipv4Addr::LOCALHOST, port, "http://x/", "video/mp4");
    cfg.connect_timeout = Duration::from_secs(30);
    let handle = spawn(cfg);
    tokio::time::sleep(Duration::from_millis(100)).await;
    tokio::time::timeout(Duration::from_secs(2), handle.stop())
        .await
        .expect("stop must not wait for the handshake");
    assert_eq!(handle.state(), SessionState::Stopped);
}

#[tokio::test]
async fn reload_sends_a_new_load_and_resumes_buffered_media() {
    let mut device = start_device(Script::Normal).await;
    let mut cfg = config(&device);
    cfg.stream_kind = cast_session::StreamKind::Buffered;
    let handle = spawn(cfg);
    wait_for(&handle, |s| *s == SessionState::Playing).await;
    handle.reload("http://198.51.100.9:1/t/new".into()).await;
    let first = device.loads.recv().await.unwrap();
    let second = tokio::time::timeout(Duration::from_secs(2), device.loads.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(!first.contains("currentTime"));
    assert!(
        second.contains("198.51.100.9") && second.contains(r#""currentTime":42.0"#),
        "{second}"
    );
    handle.stop().await;
}

#[tokio::test]
async fn volume_is_sanitized() {
    let mut device = start_device(Script::Normal).await;
    let handle = spawn(config(&device));
    wait_for(&handle, |s| *s == SessionState::Playing).await;
    handle.set_volume(f32::NAN).await;
    handle.set_volume(7.0).await;
    handle.set_muted(true).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let n = drain(&mut device)
        .iter()
        .filter(|(_, k)| k == "SET_VOLUME")
        .count();
    assert_eq!(n, 3);
    handle.stop().await;
}

#[tokio::test]
async fn a_probe_detects_a_dead_connection_long_before_the_heartbeat_timeout() {
    let device = start_device_with(
        |n| {
            if n == 0 {
                Script::MuteAfterPlaying
            } else {
                Script::Normal
            }
        },
        1,
    )
    .await;
    let mut cfg = retrying(&device);
    cfg.heartbeat_timeout = Duration::from_secs(60);
    cfg.heartbeat_interval = Duration::from_secs(30);
    cfg.probe_timeout = Duration::from_millis(300);
    let handle = spawn(cfg);
    wait_for(&handle, |s| *s == SessionState::Playing).await;
    handle.probe().await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !(device.connections.load(Ordering::SeqCst) >= 2
            && handle.state() == SessionState::Playing)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("probe forced a reconnect");
    handle.stop().await;
}

#[tokio::test]
async fn a_probe_on_a_healthy_connection_changes_nothing() {
    let device = start_device(Script::Normal).await;
    let handle = spawn(config(&device));
    wait_for(&handle, |s| *s == SessionState::Playing).await;
    handle.probe().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(handle.state(), SessionState::Playing);
    assert_eq!(device.connections.load(Ordering::SeqCst), 1);
    handle.stop().await;
}

#[tokio::test]
async fn a_peer_that_never_speaks_cast_is_not_reported_for_pinning() {
    let device = start_device(Script::Garbage).await;
    let handle = spawn(config(&device));
    wait_for(&handle, SessionState::is_terminal).await;
    assert_eq!(
        handle.fingerprint(),
        None,
        "garbage after TLS must not produce a pin"
    );

    let device = start_device(Script::GoSilent).await;
    let handle = spawn(config(&device));
    wait_for(&handle, SessionState::is_terminal).await;
    assert_eq!(
        handle.fingerprint(),
        None,
        "a silent peer must not produce a pin"
    );
}

#[tokio::test]
async fn a_real_receiver_status_releases_the_fingerprint() {
    let device = start_device(Script::Normal).await;
    let handle = spawn(config(&device));
    wait_for(&handle, |s| *s == SessionState::Playing).await;
    assert_eq!(handle.fingerprint(), Some(device.fingerprint()));
    handle.stop().await;
}
