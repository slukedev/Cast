//! Headless end to end probe against a real Cast device. Not shipped.
//!
//! Usage: `probe <clip dir> <device name fragment> <seconds>`; the clip dir holds `v.h264`
//! (Annex B, 1280x720, 30 fps, no B frames) and `a.aac` (ADTS, 48 kHz stereo).

#![allow(
    clippy::pedantic,
    missing_docs,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::{
    fmt::Write as _,
    net::{Ipv4Addr, UdpSocket},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use bytes::Bytes;
use cast_discovery::{Discovery, DiscoveryEvent};
use cast_session::{SessionConfig, SessionState};
use fmp4::{AudioConfig, LiveSegmenter, Muxer, Sample, SegmenterConfig, VideoConfig};
use media_server::{MediaServer, ServerConfig, StoredSegment};
use tracing::{
    Event, Metadata, Subscriber,
    field::{Field, Visit},
    span,
};

struct Stamp(Instant);

#[derive(Default)]
struct Msg(String);

impl Visit for Msg {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.0, "{value:?}");
        }
    }
}

impl Subscriber for Stamp {
    fn enabled(&self, m: &Metadata<'_>) -> bool {
        m.target().starts_with("cast_wire")
            || m.target().starts_with("media_request")
            || m.target().starts_with("media_server")
            || m.target().starts_with("cast_session")
    }
    fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
        span::Id::from_u64(1)
    }
    fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
    fn event(&self, e: &Event<'_>) {
        let mut m = Msg::default();
        e.record(&mut m);
        let text: String = m.0.chars().take(1500).collect();
        eprintln!(
            "[{:8.3}] {:<14} {text}",
            self.0.elapsed().as_secs_f64(),
            e.metadata().target()
        );
    }
    fn enter(&self, _: &span::Id) {}
    fn exit(&self, _: &span::Id) {}
}

fn nals(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (n, &s) in starts.iter().enumerate() {
        let mut e = starts.get(n + 1).map_or(data.len(), |next| next - 3);
        while e > s && data[e - 1] == 0 {
            e -= 1;
        }
        out.push(&data[s..e]);
    }
    out
}

fn video_samples(raw: &[u8]) -> (Vec<u8>, Vec<u8>, Vec<Sample>) {
    let (mut sps, mut pps) = (Vec::new(), Vec::new());
    let mut out = Vec::new();
    for nal in nals(raw) {
        match nal[0] & 0x1f {
            7 if sps.is_empty() => sps = nal.to_vec(),
            8 if pps.is_empty() => pps = nal.to_vec(),
            t @ (1 | 5) => {
                let mut data = Vec::with_capacity(nal.len() + 4);
                data.extend_from_slice(&u32::try_from(nal.len()).unwrap().to_be_bytes());
                data.extend_from_slice(nal);
                let n = i64::try_from(out.len()).unwrap();
                out.push(Sample {
                    data: Bytes::from(data),
                    pts_us: n * 1_000_000 / 30,
                    duration_us: 33_333,
                    is_keyframe: t == 5,
                });
            }
            _ => {}
        }
    }
    (sps, pps, out)
}

fn audio_samples(raw: &[u8]) -> Vec<Sample> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 7 <= raw.len() && raw[i] == 0xff && raw[i + 1] & 0xf0 == 0xf0 {
        let len = ((usize::from(raw[i + 3]) & 3) << 11)
            | (usize::from(raw[i + 4]) << 3)
            | (usize::from(raw[i + 5]) >> 5);
        let header = if raw[i + 1] & 1 == 0 { 9 } else { 7 };
        if len < header || i + len > raw.len() {
            break;
        }
        let n = i64::try_from(out.len()).unwrap();
        out.push(Sample {
            data: Bytes::copy_from_slice(&raw[i + header..i + len]),
            pts_us: n * 1024 * 1_000_000 / 48_000,
            duration_us: 21_333,
            is_keyframe: true,
        });
        i += len;
    }
    out
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = PathBuf::from(&args[1]);
    let wanted = args[2].to_lowercase();
    let seconds: u64 = args[3].parse().unwrap();
    tracing::subscriber::set_global_default(Stamp(Instant::now())).unwrap();

    let (sps, pps, video) = video_samples(&std::fs::read(dir.join("v.h264")).unwrap());
    let audio = audio_samples(&std::fs::read(dir.join("a.aac")).unwrap());
    eprintln!(
        "clip: {} video samples, {} audio packets",
        video.len(),
        audio.len()
    );

    let (_discovery, mut events) = Discovery::start().unwrap();
    let device = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = events.recv().await {
            if let DiscoveryEvent::Found(d) = event {
                eprintln!("found {} ({}) at {}:{}", d.name, d.model, d.host, d.port);
                if d.name.to_lowercase().contains(&wanted) {
                    return d;
                }
            }
        }
        panic!("discovery ended");
    })
    .await
    .expect("device not found in 20 s");

    let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
    probe.connect((device.host, 8009)).unwrap();
    let std::net::IpAddr::V4(bind) = probe.local_addr().unwrap().ip() else {
        panic!("no ipv4 route");
    };
    eprintln!("local address facing the device: {bind}");

    let muxer = Muxer::new(
        VideoConfig {
            width: 1280,
            height: 720,
            sps,
            pps,
        },
        Some(AudioConfig {
            sample_rate: 48_000,
            channels: 2,
        }),
    )
    .unwrap();
    let target_s: f64 = args.get(4).map_or(1.0, |v| v.parse().unwrap());
    let offset_s: Option<f64> = args.get(5).map(|v| v.parse().unwrap());
    let mut segmenter = LiveSegmenter::new(
        muxer,
        SegmenterConfig {
            target_us: (target_s * 1e6) as i64,
            ..SegmenterConfig::default()
        },
    );
    let server = MediaServer::start(ServerConfig::for_device(bind, device.host))
        .await
        .unwrap();
    let store = server.live().clone();
    store.set_init(segmenter.init_segment());
    store.set_start_offset_us(offset_s.map(|o| (o * 1e6) as i64));
    let url = server.url(bind, "index.m3u8");
    eprintln!("serving on port {}", server.port());

    let session = Arc::new(Mutex::new(None));
    let started = Instant::now();
    let mut vi = 0usize;
    let mut ai = 0usize;
    let mut segments = 0u32;
    let mut last_state = String::new();
    let mut seg_times: Vec<f64> = Vec::new();
    let deadline = Duration::from_secs(seconds);
    let mut state_rx = None;
    let mut playing_at: Option<f64> = None;
    let mut tick = tokio::time::interval(Duration::from_millis(5));
    while started.elapsed() < deadline {
        tick.tick().await;
        let now_us = i64::try_from(started.elapsed().as_micros()).unwrap();
        while i64::try_from(vi).unwrap() * 1_000_000 / 30 <= now_us {
            let mut s = video[vi % video.len()].clone();
            s.pts_us = i64::try_from(vi).unwrap() * 1_000_000 / 30;
            vi += 1;
            if let Some(seg) = segmenter.push_video(s).unwrap() {
                segments += 1;
                seg_times.push(started.elapsed().as_secs_f64());
                eprintln!(
                    "[{:8.3}] segment #{} {:.3}s {} bytes",
                    started.elapsed().as_secs_f64(),
                    seg.sequence,
                    seg.duration_us as f64 / 1e6,
                    seg.data.len()
                );
                store.push(StoredSegment {
                    sequence: seg.sequence,
                    duration_us: seg.duration_us,
                    data: seg.data,
                });
                if session.lock().unwrap().is_none() {
                    let cfg = SessionConfig::new(
                        device.host,
                        device.port,
                        url.clone(),
                        "application/x-mpegURL",
                    );
                    let handle = cast_session::spawn(cfg);
                    state_rx = Some(handle.subscribe());
                    *session.lock().unwrap() = Some(handle);
                }
            }
        }
        while i64::try_from(ai).unwrap() * 1024 * 1_000_000 / 48_000 <= now_us {
            let mut s = audio[ai % audio.len()].clone();
            s.pts_us = i64::try_from(ai).unwrap() * 1024 * 1_000_000 / 48_000;
            ai += 1;
            segmenter.push_audio(s);
        }
        if let Some(rx) = &state_rx {
            let state = format!("{:?}", *rx.borrow());
            if state != last_state {
                eprintln!("[{:8.3}] STATE {state}", started.elapsed().as_secs_f64());
                if state == "Playing" && playing_at.is_none() {
                    playing_at = Some(started.elapsed().as_secs_f64());
                }
                last_state = state;
            }
        }
    }
    eprintln!(
        "sent {vi} video samples, {segments} segments in {:?}",
        started.elapsed()
    );
    eprintln!("playing at: {playing_at:?}");
    let handle = session.lock().unwrap().take();
    if let Some(handle) = handle {
        let _ = tokio::time::timeout(Duration::from_secs(5), handle.stop()).await;
        eprintln!("final state {:?}", handle.state());
        assert!(matches!(
            handle.state(),
            SessionState::Stopped | SessionState::Error(_) | SessionState::Idle
        ));
    }
    drop(server);
}
