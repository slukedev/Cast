use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpStream},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use bytes::BytesMut;
use cast_proto::{
    CastMessage, FrameCodec,
    namespace::{
        CONNECTION, DEFAULT_MEDIA_RECEIVER, HEARTBEAT, MEDIA, MIRRORING_RECEIVER, RECEIVER, WEBRTC,
    },
    payload::Incoming,
};
use cast_streaming::{
    h264::split_annex_b,
    offer::parse_offer_cipher,
    testkit::{FakeReceiver, FakeReceiverConfig, RxStreamConfig},
};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use tokio_rustls::TlsAcceptor;

use cast_session::Backoff;

use super::*;

#[test]
fn options_are_validated() {
    let ok = StreamingOptions {
        fps: 30,
        max_bitrate: 4_000_000,
        target_delay_ms: 200,
        adaptive_delay: true,
    };
    assert!(validate(&ok).is_ok());
    assert!(validate(&StreamingOptions { fps: 0, ..ok }).is_err());
    assert!(validate(&StreamingOptions { fps: 500, ..ok }).is_err());
    assert!(
        validate(&StreamingOptions {
            max_bitrate: 10,
            ..ok
        })
        .is_err()
    );
    assert!(
        validate(&StreamingOptions {
            target_delay_ms: 5,
            ..ok
        })
        .is_err()
    );
    assert!(
        validate(&StreamingOptions {
            target_delay_ms: 5000,
            ..ok
        })
        .is_err()
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Behavior {
    Mirrors,
    RefusesMirroringLaunch,
    RejectsOffer,
    DropsFirstConnection,
    DropsEveryConnection,
}

struct Fake {
    port: u16,
    seen: Arc<Mutex<Vec<(String, String)>>>,
    receiver: Arc<Mutex<Option<FakeReceiver>>>,
}

fn start_fake(behavior: Behavior) -> Fake {
    let rt = runtime::handle().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let receiver = Arc::new(Mutex::new(None));
    let (s2, r2) = (seen.clone(), receiver.clone());
    let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let port = rt.block_on(async move {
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
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let (acceptor, seen, slot) = (acceptor.clone(), s2.clone(), r2.clone());
                let nth = connections.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::spawn(serve(acceptor, tcp, behavior, nth, seen, slot));
            }
        });
        port
    });
    Fake {
        port,
        seen,
        receiver,
    }
}

#[allow(clippy::too_many_lines)]
async fn serve(
    acceptor: TlsAcceptor,
    tcp: tokio::net::TcpStream,
    behavior: Behavior,
    nth: usize,
    seen: Arc<Mutex<Vec<(String, String)>>>,
    slot: Arc<Mutex<Option<FakeReceiver>>>,
) {
    let Ok(mut tls) = acceptor.accept(tcp).await else {
        return;
    };
    let mut buf = BytesMut::new();
    let mut drop_at: Option<tokio::time::Instant> = None;
    let mirror_app = format!(
        r#"{{"appId":"{MIRRORING_RECEIVER}","sessionId":"mirror-1","transportId":"transport-m"}}"#
    );
    let media_app = format!(
        r#"{{"appId":"{DEFAULT_MEDIA_RECEIVER}","sessionId":"media-1","transportId":"transport-d"}}"#
    );
    loop {
        while let Ok(Some(msg)) = FrameCodec::decode(&mut buf) {
            let text = msg.text().unwrap_or_default().to_owned();
            let body = Incoming::parse(&text);
            seen.lock()
                .unwrap()
                .push((msg.namespace.clone(), body.kind.clone()));
            let rid = body.request_id.unwrap_or(0);
            let status = |app: &str| {
                format!(
                    r#"{{"type":"RECEIVER_STATUS","requestId":{rid},"status":{{"applications":[{app}]}}}}"#
                )
            };
            let mut out = Vec::new();
            let to_sender =
                |src: &str, ns: &str, b: String| CastMessage::json(src, "sender-0", ns, b);
            match (msg.namespace.as_str(), body.kind.as_str()) {
                (HEARTBEAT, "PING") => out.push(to_sender("receiver-0", HEARTBEAT, r#"{"type":"PONG"}"#.into())),
                (RECEIVER, "GET_STATUS") => out.push(to_sender("receiver-0", RECEIVER, status(""))),
                (RECEIVER, "LAUNCH") if text.contains(MIRRORING_RECEIVER) => {
                    if behavior == Behavior::RefusesMirroringLaunch {
                        out.push(to_sender("receiver-0", RECEIVER, r#"{"type":"LAUNCH_ERROR","reason":"NOT_ALLOWED"}"#.into()));
                    } else {
                        out.push(to_sender("receiver-0", RECEIVER, status(&mirror_app)));
                    }
                }
                (RECEIVER, "LAUNCH") => out.push(to_sender("receiver-0", RECEIVER, status(&media_app))),
                (MEDIA, "LOAD") => out.push(to_sender(
                    "transport-d",
                    MEDIA,
                    r#"{"type":"MEDIA_STATUS","status":[{"mediaSessionId":1,"playerState":"PLAYING"}]}"#.into(),
                )),
                (WEBRTC, "OFFER") => {
                    let offer: serde_json::Value = serde_json::from_str(&text).unwrap();
                    let seq = offer["seqNum"].as_u64().unwrap();
                    if behavior == Behavior::RejectsOffer {
                        out.push(to_sender("transport-m", WEBRTC, format!(
                            r#"{{"type":"ANSWER","seqNum":{seq},"result":"error","error":{{"code":1,"description":"no"}}}}"#
                        )));
                    } else {
                        let streams = offer["offer"]["supportedStreams"].as_array().unwrap();
                        let rx = streams
                            .iter()
                            .enumerate()
                            .map(|(i, s)| RxStreamConfig {
                                sender_ssrc: u32::try_from(s["ssrc"].as_u64().unwrap()).unwrap(),
                                receiver_ssrc: 700 + u32::try_from(i).unwrap(),
                                cipher: parse_offer_cipher(s).unwrap(),
                            })
                            .collect();
                        let fake = FakeReceiver::start(FakeReceiverConfig::new(rx)).await;
                        let port = fake.addr().port();
                        *slot.lock().unwrap() = Some(fake);
                        if behavior == Behavior::DropsEveryConnection
                            || (behavior == Behavior::DropsFirstConnection && nth == 0)
                        {
                            drop_at = Some(tokio::time::Instant::now() + Duration::from_millis(400));
                        }
                        let indexes: Vec<usize> = (0..streams.len()).collect();
                        let ssrcs: Vec<u32> = (0..streams.len()).map(|i| 700 + u32::try_from(i).unwrap()).collect();
                        out.push(to_sender("transport-m", WEBRTC, format!(
                            r#"{{"type":"ANSWER","seqNum":{seq},"result":"ok","answer":{{"udpPort":{port},"sendIndexes":{indexes:?},"ssrcs":{ssrcs:?}}}}}"#
                        )));
                    }
                }
                _ => {}
            }
            let _ = CONNECTION;
            for m in out {
                let mut frame = BytesMut::new();
                FrameCodec::encode(&m, &mut frame).unwrap();
                if tls.write_all(&frame).await.is_err() {
                    return;
                }
            }
        }
        let read = async { tls.read_buf(&mut buf).await };
        let read = match drop_at {
            Some(at) => match tokio::time::timeout_at(at, read).await {
                Ok(r) => r,
                Err(_) => return,
            },
            None => read.await,
        };
        match read {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
    }
}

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

fn device(port: u16) -> CastDevice {
    CastDevice {
        id: "id".into(),
        name: "Test".into(),
        model: "Test".into(),
        host: "127.0.0.1".into(),
        port,
    }
}

fn video_params() -> VideoParams {
    VideoParams {
        width: 1280,
        height: 720,
        sps: vec![0x67, 0x64, 0x00, 0x1f, 0xac],
        pps: vec![0x68, 0xee, 0x3c],
    }
}

fn options() -> StreamingOptions {
    StreamingOptions {
        fps: 30,
        max_bitrate: 4_000_000,
        target_delay_ms: 200,
        adaptive_delay: true,
    }
}

fn sample(index: i64, key: bool) -> EncodedSample {
    let mut data = vec![0, 0, 0, 9, if key { 0x65 } else { 0x41 }];
    data.extend_from_slice(&[7u8; 8]);
    EncodedSample {
        data,
        pts_us: index * 33_000,
        duration_us: 33_000,
        is_keyframe: key,
    }
}

fn prepare(port: u16, recorder: &Arc<Recorder>) -> Arc<CastStream> {
    prepare_with(port, recorder, reconnect_policy())
}

fn prepare_with(port: u16, recorder: &Arc<Recorder>, reconnect: Reconnect) -> Arc<CastStream> {
    CastEngine::prepare_streaming(
        device(port),
        video_params(),
        Some(AudioParams {
            sample_rate: 48_000,
            channels: 2,
        }),
        None,
        options(),
        LatencyProfile::Balanced,
        recorder.clone(),
        reconnect,
    )
    .unwrap()
}

fn quick_backoff(max_attempts: u32) -> Reconnect {
    Reconnect {
        backoff: Backoff {
            base: Duration::from_millis(30),
            max: Duration::from_millis(60),
            max_attempts,
        },
        stable_after: Duration::from_secs(30),
    }
}

fn count(seen: &Mutex<Vec<(String, String)>>, kind: &str) -> usize {
    seen.lock().unwrap().iter().filter(|k| k.1 == kind).count()
}

fn wait_until(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        if ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out waiting for {what}");
}

fn http_get(port: u16, path: &str) -> String {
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

fn push_frames(stream: &CastStream, count: i64, key_every: i64) {
    for i in 0..count {
        let key = i % key_every == 0;
        if key || !stream.take_keyframe_request() {
            let _ = stream.push_video(sample(i, key)).unwrap();
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn a_cast_streaming_stream_negotiates_streams_and_stops() {
    let fake = start_fake(Behavior::Mirrors);
    let recorder = Arc::new(Recorder::default());
    let stream = prepare(fake.port, &recorder);
    assert_eq!(stream.transport(), Transport::CastStreaming);
    assert_eq!(stream.audio_codec(), StreamAudioCodec::Opus);
    assert!(
        !stream
            .push_audio(EncodedSample {
                data: vec![1],
                pts_us: 0,
                duration_us: 0,
                is_keyframe: true
            })
            .unwrap(),
        "untagged audio is refused"
    );

    wait_until("a keyframe request after negotiation", || {
        stream.take_keyframe_request()
    });
    for i in 0..30 {
        let _ = stream.push_video(sample(i, i == 0)).unwrap();
        std::thread::sleep(Duration::from_millis(15));
    }
    wait_until("playing", || {
        recorder
            .states
            .lock()
            .unwrap()
            .contains(&CastState::Playing)
    });
    assert!(
        recorder
            .states
            .lock()
            .unwrap()
            .contains(&CastState::Launching)
    );
    assert_eq!(stream.transport(), Transport::CastStreaming);
    wait_until("stats", || {
        stream.streaming_stats().is_some_and(|s| s.frames_acked > 5)
    });

    let mut receiver = fake.receiver.lock().unwrap().take().unwrap();
    let rt = runtime::handle().unwrap();
    let first = rt
        .block_on(receiver.next_frame(Duration::from_secs(2)))
        .unwrap();
    let types: Vec<u8> = split_annex_b(&first.data)
        .iter()
        .map(|n| n[0] & 0x1f)
        .collect();
    assert_eq!(
        types,
        [7, 8, 5],
        "SPS and PPS are put in front of the key frame"
    );
    assert!(first.key);

    rt.block_on(stream.stop());
    assert!(fake.seen.lock().unwrap().iter().any(|k| k.1 == "STOP"));
    rt.block_on(receiver.stop());
}

#[test]
fn a_refused_mirroring_launch_falls_back_to_hls() {
    let fake = start_fake(Behavior::RefusesMirroringLaunch);
    let recorder = Arc::new(Recorder::default());
    let stream = prepare(fake.port, &recorder);
    wait_until("the fallback", || stream.transport() == Transport::Hls);
    assert_eq!(stream.audio_codec(), StreamAudioCodec::AacLc);
    assert!(
        !stream
            .push_audio_tagged(StreamAudioCodec::Opus, sample(0, true))
            .unwrap(),
        "audio in the old codec is ignored, not muxed"
    );
    wait_until("a keyframe request", || stream.take_keyframe_request());

    for i in 0..80 {
        let _ = stream.push_video(sample(i, i % 15 == 0)).unwrap();
        std::thread::sleep(Duration::from_millis(15));
    }
    wait_until("the HLS session to play", || {
        recorder
            .states
            .lock()
            .unwrap()
            .contains(&CastState::Playing)
    });
    let port = stream
        .server_port()
        .expect("the HLS server runs after the fallback");
    let rest = stream.server_url("index.m3u8").unwrap();
    let rest = rest.strip_prefix("http://").unwrap();
    let playlist = http_get(port, &rest[rest.find('/').unwrap()..]);
    assert!(playlist.starts_with("HTTP/1.1 200"), "{playlist}");
    assert!(playlist.contains("#EXTM3U"));
    assert!(fake.seen.lock().unwrap().iter().any(|k| k.1 == "LOAD"));
    runtime::handle().unwrap().block_on(stream.stop());
}

#[test]
fn a_dropped_connection_is_re_established_and_keeps_mirroring() {
    let fake = start_fake(Behavior::DropsFirstConnection);
    let recorder = Arc::new(Recorder::default());
    let stream = prepare_with(fake.port, &recorder, quick_backoff(4));
    stream.set_muted(true);
    let mut i = 0;
    wait_until("a second negotiation", || {
        if i % 30 == 0 || stream.take_keyframe_request() {
            let _ = stream.push_video(sample(i, true)).unwrap();
        } else {
            let _ = stream.push_video(sample(i, false)).unwrap();
        }
        i += 1;
        std::thread::sleep(Duration::from_millis(15));
        count(&fake.seen, "OFFER") >= 2
            && recorder
                .states
                .lock()
                .unwrap()
                .iter()
                .filter(|s| **s == CastState::Playing)
                .count()
                >= 2
    });
    assert_eq!(stream.transport(), Transport::CastStreaming);
    assert!(
        recorder
            .states
            .lock()
            .unwrap()
            .contains(&CastState::Connecting { attempt: 1 }),
        "the retry is reported"
    );
    assert!(
        !recorder
            .states
            .lock()
            .unwrap()
            .iter()
            .any(|s| matches!(s, CastState::Failed { .. } | CastState::Stopped)),
        "a drop that heals is not a failure"
    );
    wait_until("the mute reaching the second connection", || {
        count(&fake.seen, "SET_VOLUME") >= 2
    });
    runtime::handle().unwrap().block_on(stream.stop());
}

#[test]
fn repeated_connection_failures_fall_back_to_hls() {
    let fake = start_fake(Behavior::DropsEveryConnection);
    let recorder = Arc::new(Recorder::default());
    let stream = prepare_with(fake.port, &recorder, quick_backoff(2));
    let mut i = 0;
    wait_until("the fallback", || {
        let _ = stream.push_video(sample(i, i % 10 == 0)).unwrap();
        i += 1;
        std::thread::sleep(Duration::from_millis(15));
        stream.transport() == Transport::Hls
    });
    assert_eq!(stream.audio_codec(), StreamAudioCodec::AacLc);
    assert_eq!(count(&fake.seen, "OFFER"), 3, "one try plus two retries");
    runtime::handle().unwrap().block_on(stream.stop());
}

#[test]
fn a_rejected_offer_falls_back_and_stops_the_mirroring_app() {
    let fake = start_fake(Behavior::RejectsOffer);
    let recorder = Arc::new(Recorder::default());
    let stream = prepare(fake.port, &recorder);
    wait_until("the fallback", || stream.transport() == Transport::Hls);
    assert!(fake.seen.lock().unwrap().iter().any(|k| k.1 == "STOP"));
    runtime::handle().unwrap().block_on(stream.stop());
}

#[test]
fn an_unreachable_device_fails_without_falling_back() {
    let probe = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);
    let recorder = Arc::new(Recorder::default());
    let stream = prepare(port, &recorder);
    wait_until("a failure", || {
        recorder.states.lock().unwrap().iter().any(|s| {
            matches!(
                s,
                CastState::Failed {
                    reason: FailureReason::Unreachable,
                    ..
                }
            )
        })
    });
    assert_eq!(stream.transport(), Transport::CastStreaming);
    runtime::handle().unwrap().block_on(stream.stop());
}

#[test]
fn hls_requests_keep_the_old_behavior() {
    let recorder = Arc::new(Recorder::default());
    let stream = CastEngine::new()
        .prepare_live_cast_with_transport(
            device(1),
            video_params(),
            None,
            None,
            Transport::Hls,
            options(),
            LatencyProfile::Balanced,
            recorder,
        )
        .unwrap();
    assert_eq!(stream.transport(), Transport::Hls);
    assert!(stream.push_audio(sample(0, true)).unwrap());
    runtime::handle().unwrap().block_on(stream.stop());
}

#[test]
fn invalid_streaming_parameters_are_refused() {
    let recorder = Arc::new(Recorder::default());
    let bad = StreamingOptions {
        fps: 0,
        ..options()
    };
    let r = CastEngine::new().prepare_live_cast_with_transport(
        device(1),
        video_params(),
        None,
        None,
        Transport::CastStreaming,
        bad,
        LatencyProfile::Balanced,
        recorder.clone(),
    );
    assert!(matches!(r, Err(CastError::Media { .. })));
    let mut video = video_params();
    video.sps = vec![0x68];
    let r = CastEngine::new().prepare_live_cast_with_transport(
        device(1),
        video,
        None,
        None,
        Transport::CastStreaming,
        options(),
        LatencyProfile::Balanced,
        recorder,
    );
    assert!(matches!(r, Err(CastError::Media { .. })));
    let _ = push_frames;
}
