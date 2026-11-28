//! Mirror sessions against an in-process fake Cast device (TLS control channel) that hands out a
//! fake UDP receiver after the `OFFER`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![allow(clippy::too_many_lines, missing_docs)]

use std::{
    net::Ipv4Addr,
    sync::{Arc, Mutex},
    time::Duration,
};

use bytes::BytesMut;
use cast_proto::{
    CastMessage, FrameCodec,
    namespace::{CONNECTION, HEARTBEAT, MIRRORING_RECEIVER, RECEIVER, WEBRTC},
    payload::Incoming,
};
use cast_session::{MirrorConfig, MirrorError, MirrorSession, SessionError, SessionState};
use cast_streaming::{
    SendStatus, VideoFrame, VideoOffer,
    h264::AnnexBConverter,
    offer::parse_offer_cipher,
    testkit::{FakeReceiver, FakeReceiverConfig, RxStreamConfig},
};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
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
    RejectOffer,
    NoAnswer,
    AppAlreadyRunning,
    AppCloses,
    VolumeChange,
    AppEndsQuietly,
}

struct Device {
    port: u16,
    seen: mpsc::UnboundedReceiver<(String, String)>,
    receiver: Arc<Mutex<Option<FakeReceiver>>>,
}

fn acceptor() -> TlsAcceptor {
    let cert = rcgen::generate_simple_self_signed(vec!["cast.local".into()]).unwrap();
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

async fn write<W: AsyncWriteExt + Unpin>(w: &mut W, msg: &CastMessage) {
    let mut frame = BytesMut::new();
    FrameCodec::encode(msg, &mut frame).unwrap();
    let _ = w.write_all(&frame).await;
}

const APP: &str = r#"{"appId":"0F5096E8","sessionId":"mirror-1","transportId":"transport-9"}"#;

async fn start_device(script: Script) -> Device {
    let acceptor = acceptor();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (seen_tx, seen) = mpsc::unbounded_channel();
    let receiver = Arc::new(Mutex::new(None));
    let slot = receiver.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            let seen_tx = seen_tx.clone();
            let slot = slot.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut buf = BytesMut::new();
                let mut launched = false;
                loop {
                    while let Ok(Some(msg)) = FrameCodec::decode(&mut buf) {
                        let text = msg.text().unwrap_or_default().to_owned();
                        let body = Incoming::parse(&text);
                        let _ = seen_tx.send((msg.namespace.clone(), body.kind.clone()));
                        let rid = body.request_id.unwrap_or(0);
                        let status = |apps: &str| {
                            format!(
                                r#"{{"type":"RECEIVER_STATUS","requestId":{rid},"status":{{"applications":[{apps}]}}}}"#
                            )
                        };
                        let from_receiver = |ns: &str, body: &str| {
                            CastMessage::json("receiver-0", &msg.source_id, ns, body)
                        };
                        match (msg.namespace.as_str(), body.kind.as_str()) {
                            (HEARTBEAT, "PING") => {
                                write(&mut tls, &from_receiver(HEARTBEAT, r#"{"type":"PONG"}"#))
                                    .await;
                            }
                            (RECEIVER, "GET_STATUS") => {
                                let apps = if script == Script::AppAlreadyRunning || launched {
                                    APP
                                } else {
                                    ""
                                };
                                write(&mut tls, &from_receiver(RECEIVER, &status(apps))).await;
                            }
                            (RECEIVER, "LAUNCH") if script == Script::RefuseLaunch => {
                                write(
                                    &mut tls,
                                    &from_receiver(
                                        RECEIVER,
                                        r#"{"type":"LAUNCH_ERROR","reason":"NOT_ALLOWED"}"#,
                                    ),
                                )
                                .await;
                            }
                            (RECEIVER, "LAUNCH") => {
                                launched = script != Script::AppEndsQuietly;
                                assert!(
                                    text.contains(MIRRORING_RECEIVER),
                                    "launches the mirroring app"
                                );
                                write(&mut tls, &from_receiver(RECEIVER, &status(APP))).await;
                            }
                            (WEBRTC, "OFFER") => {
                                let offer: serde_json::Value = serde_json::from_str(&text).unwrap();
                                let seq = offer["seqNum"].as_u64().unwrap();
                                let reply = |body: String| {
                                    CastMessage::json("transport-9", "sender-0", WEBRTC, body)
                                };
                                match script {
                                    Script::NoAnswer => {}
                                    Script::RejectOffer => {
                                        write(&mut tls, &reply(format!(
                                            r#"{{"type":"ANSWER","seqNum":{seq},"result":"error","error":{{"code":5,"description":"unsupported"}}}}"#
                                        ))).await;
                                    }
                                    _ => {
                                        let streams =
                                            offer["offer"]["supportedStreams"].as_array().unwrap();
                                        let rx_streams = streams
                                            .iter()
                                            .enumerate()
                                            .map(|(i, s)| RxStreamConfig {
                                                sender_ssrc: u32::try_from(
                                                    s["ssrc"].as_u64().unwrap(),
                                                )
                                                .unwrap(),
                                                receiver_ssrc: 500 + u32::try_from(i).unwrap(),
                                                cipher: parse_offer_cipher(s).unwrap(),
                                            })
                                            .collect();
                                        let fake = FakeReceiver::start(FakeReceiverConfig::new(
                                            rx_streams,
                                        ))
                                        .await;
                                        let port = fake.addr().port();
                                        *slot.lock().unwrap() = Some(fake);
                                        write(&mut tls, &reply(format!(
                                            r#"{{"type":"ANSWER","seqNum":{seq},"result":"ok","answer":{{"castMode":"mirroring","udpPort":{port},"sendIndexes":[0],"ssrcs":[500]}}}}"#
                                        ))).await;
                                        if matches!(
                                            script,
                                            Script::VolumeChange | Script::AppEndsQuietly
                                        ) {
                                            tokio::time::sleep(Duration::from_millis(100)).await;
                                            for muted in [true, false] {
                                                write(&mut tls, &from_receiver(RECEIVER, &format!(
                                                    r#"{{"type":"RECEIVER_STATUS","requestId":0,"status":{{"volume":{{"level":0.4,"muted":{muted}}}}}}}"#
                                                ))).await;
                                            }
                                        }
                                        if script == Script::AppCloses {
                                            tokio::time::sleep(Duration::from_millis(100)).await;
                                            write(
                                                &mut tls,
                                                &CastMessage::json(
                                                    "transport-9",
                                                    "sender-0",
                                                    CONNECTION,
                                                    r#"{"type":"CLOSE"}"#,
                                                ),
                                            )
                                            .await;
                                        }
                                    }
                                }
                            }
                            _ => {}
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
    Device {
        port,
        seen,
        receiver,
    }
}

fn config(port: u16) -> MirrorConfig {
    let mut c = MirrorConfig::new(
        Ipv4Addr::LOCALHOST,
        port,
        Ipv4Addr::LOCALHOST,
        VideoOffer {
            width: 1280,
            height: 720,
            fps: 30,
            max_bitrate: 4_000_000,
        },
    );
    c.launch_timeout = Duration::from_secs(2);
    c.answer_timeout = Duration::from_millis(500);
    c.heartbeat_interval = Duration::from_millis(100);
    c.heartbeat_timeout = Duration::from_secs(2);
    c
}

fn kinds(device: &mut Device) -> Vec<(String, String)> {
    std::iter::from_fn(|| device.seen.try_recv().ok()).collect()
}

async fn wait_state(session: &MirrorSession, want: impl Fn(&SessionState) -> bool) -> SessionState {
    let mut rx = session.subscribe();
    tokio::time::timeout(Duration::from_secs(5), rx.wait_for(|s| want(s)))
        .await
        .expect("state reached in time")
        .unwrap()
        .clone()
}

fn frame(index: i64, key: bool) -> VideoFrame {
    let converter = AnnexBConverter::new(&[0x67, 1, 2], &[0x68, 3], 4).unwrap();
    let mut avcc = vec![0, 0, 0, 9, if key { 0x65 } else { 0x41 }];
    avcc.extend_from_slice(&[7u8; 8]);
    VideoFrame {
        annex_b: converter.convert(&avcc, key).unwrap(),
        key,
        pts_us: index * 33_000,
    }
}

#[tokio::test]
async fn launches_negotiates_streams_and_stops_cleanly() {
    let mut device = start_device(Script::Normal).await;
    let session = MirrorSession::start(config(device.port)).await.unwrap();
    assert_eq!(session.state(), SessionState::Loaded);

    for i in 0..10 {
        assert_eq!(session.send_video(frame(i, i == 0)), SendStatus::Queued);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        wait_state(&session, |s| *s == SessionState::Playing).await,
        SessionState::Playing
    );

    let mut receiver = device.receiver.lock().unwrap().take().unwrap();
    for i in 0..10 {
        let got = receiver.next_frame(Duration::from_secs(2)).await.unwrap();
        assert_eq!(got.frame_id, i);
        assert_eq!(got.data[4] & 0x1f, if i == 0 { 7 } else { 1 });
    }

    session.stop().await;
    assert_eq!(session.state(), SessionState::Stopped);
    let seen = kinds(&mut device);
    let launch = seen.iter().position(|k| k.1 == "LAUNCH").unwrap();
    let offer = seen.iter().position(|k| k.1 == "OFFER").unwrap();
    let stop = seen.iter().position(|k| k.1 == "STOP").unwrap();
    assert!(launch < offer && offer < stop);
    receiver.stop().await;
}

#[tokio::test]
async fn an_app_that_was_already_running_is_reused_and_left_running() {
    let mut device = start_device(Script::AppAlreadyRunning).await;
    let session = MirrorSession::start(config(device.port)).await.unwrap();
    session.stop().await;
    let seen = kinds(&mut device);
    assert!(!seen.iter().any(|k| k.1 == "LAUNCH"));
    assert!(seen.iter().any(|k| k.1 == "OFFER"));
    assert!(
        !seen.iter().any(|k| k.1 == "STOP"),
        "never stop an app we did not start"
    );
}

#[tokio::test]
async fn a_rejected_offer_stops_the_app_and_allows_fallback() {
    let mut device = start_device(Script::RejectOffer).await;
    let err = MirrorSession::start(config(device.port))
        .await
        .err()
        .unwrap();
    assert!(
        matches!(err, MirrorError::Rejected(ref m) if m.contains("unsupported")),
        "{err}"
    );
    assert!(err.can_fall_back());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(kinds(&mut device).iter().any(|k| k.1 == "STOP"));
}

#[tokio::test]
async fn a_refused_launch_allows_fallback_without_an_offer() {
    let mut device = start_device(Script::RefuseLaunch).await;
    let err = MirrorSession::start(config(device.port))
        .await
        .err()
        .unwrap();
    assert!(matches!(
        err,
        MirrorError::Session(SessionError::LaunchRefused(_))
    ));
    assert!(err.can_fall_back());
    assert!(!kinds(&mut device).iter().any(|k| k.1 == "OFFER"));
}

#[tokio::test]
async fn an_unanswered_offer_times_out_and_allows_fallback() {
    let device = start_device(Script::NoAnswer).await;
    let started = std::time::Instant::now();
    let err = MirrorSession::start(config(device.port))
        .await
        .err()
        .unwrap();
    assert!(matches!(err, MirrorError::Rejected(_)));
    assert!(err.can_fall_back());
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn an_unreachable_device_is_not_a_reason_to_fall_back() {
    let probe = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);
    let err = MirrorSession::start(config(port)).await.err().unwrap();
    assert!(matches!(
        err,
        MirrorError::Session(SessionError::Unreachable(_))
    ));
    assert!(!err.can_fall_back());
}

#[tokio::test]
async fn the_receiver_closing_the_app_ends_the_session() {
    let device = start_device(Script::AppCloses).await;
    let session = MirrorSession::start(config(device.port)).await.unwrap();
    assert_eq!(
        wait_state(&session, SessionState::is_terminal).await,
        SessionState::Stopped
    );
}

#[tokio::test]
async fn dropping_the_session_still_sends_stop() {
    let mut device = start_device(Script::Normal).await;
    let session = MirrorSession::start(config(device.port)).await.unwrap();
    drop(session);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(kinds(&mut device).iter().any(|k| k.1 == "STOP"));
}

#[tokio::test]
async fn a_volume_only_status_does_not_end_the_session() {
    let mut device = start_device(Script::VolumeChange).await;
    let session = MirrorSession::start(config(device.port)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(
        !session.state().is_terminal(),
        "state was {:?}",
        session.state()
    );
    let seen = kinds(&mut device);
    assert!(
        seen.iter().filter(|k| k.1 == "GET_STATUS").count() >= 2,
        "the status was double checked: {seen:?}"
    );
    assert!(!seen.iter().any(|k| k.1 == "STOP"));
    session.stop().await;
}

#[tokio::test]
async fn an_app_that_ended_is_noticed_through_the_status_probe() {
    let device = start_device(Script::AppEndsQuietly).await;
    let session = MirrorSession::start(config(device.port)).await.unwrap();
    assert_eq!(
        wait_state(&session, SessionState::is_terminal).await,
        SessionState::Stopped
    );
}
