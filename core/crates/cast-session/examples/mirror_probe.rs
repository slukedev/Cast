//! Headless Cast Streaming probe: finds a device by name, mirrors a synthetic test pattern for a
//! few seconds, prints sender side statistics, and always stops the receiver app.
//!
//! ```text
//! cargo run -p cast-session --example mirror_probe -- --device "Entryway" --seconds 30
//! ```
//!
//! The pattern comes from `ffmpeg` (`testsrc2` with its built in frame counter, encoded with
//! libx264 for low latency). Nothing is shown or recorded on this Mac.

#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::indexing_slicing,
    clippy::too_many_lines
)]

use std::{
    net::{Ipv4Addr, UdpSocket},
    process::Stdio,
    time::{Duration, Instant},
};

use cast_discovery::{Device, Discovery, DiscoveryEvent};
use cast_session::{MirrorConfig, MirrorSession, SessionState};
use cast_streaming::{SendStatus, VideoFrame, VideoOffer};
use tokio::{io::AsyncReadExt, process::Command};

const HARD_LIMIT_SECS: u64 = 45;

struct Args {
    device: String,
    seconds: u64,
    fps: u32,
    bitrate: u32,
    delay_ms: u16,
    adaptive: bool,
    videotoolbox: bool,
}

fn parse_args() -> Args {
    let mut args = Args {
        device: "Entryway".into(),
        seconds: 30,
        fps: 30,
        bitrate: 4_000_000,
        delay_ms: 250,
        adaptive: true,
        videotoolbox: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let value = it.next().unwrap_or_default();
        match flag.as_str() {
            "--device" => args.device = value,
            "--seconds" => args.seconds = value.parse().unwrap_or(30),
            "--fps" => args.fps = value.parse().unwrap_or(30),
            "--bitrate" => args.bitrate = value.parse().unwrap_or(4_000_000),
            "--delay" => args.delay_ms = value.parse().unwrap_or(200),
            "--adaptive" => args.adaptive = value != "off",
            "--encoder" => args.videotoolbox = value == "vt",
            other => eprintln!("ignoring unknown flag {other}"),
        }
    }
    args.seconds = args.seconds.min(HARD_LIMIT_SECS);
    args
}

async fn find(name: &str) -> Option<Device> {
    let (discovery, mut rx) = Discovery::start().ok()?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    let mut tick = tokio::time::interval(Duration::from_millis(1500));
    loop {
        tokio::select! {
            event = rx.recv() => match event? {
                DiscoveryEvent::Found(d) if d.name.to_lowercase().contains(&name.to_lowercase()) => return Some(d),
                _ => {}
            },
            _ = tick.tick() => discovery.refresh(),
            () = tokio::time::sleep_until(deadline) => return None,
        }
    }
}

fn local_ip_towards(device: Ipv4Addr) -> Option<Ipv4Addr> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect((device, 8009)).ok()?;
    match s.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) => Some(ip),
        std::net::IpAddr::V6(_) => None,
    }
}

/// Splits an Annex B stream with access unit delimiters into access units.
struct AuSplitter {
    buf: Vec<u8>,
}

impl AuSplitter {
    fn push(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(chunk);
        let mut starts = Vec::new();
        let mut i = 0;
        while i + 4 < self.buf.len() {
            if self.buf[i..i + 4] == [0, 0, 0, 1] && self.buf[i + 4] & 0x1f == 9 {
                starts.push(i);
                i += 4;
            } else {
                i += 1;
            }
        }
        let mut out = Vec::new();
        for pair in starts.windows(2) {
            out.push(self.buf[pair[0]..pair[1]].to_vec());
        }
        if let Some(&last) = starts.last() {
            self.buf.drain(..last);
        }
        out
    }
}

fn has_idr(au: &[u8]) -> bool {
    au.windows(4)
        .any(|w| w[..3] == [0, 0, 1] && w[3] & 0x1f == 5)
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let args = parse_args();
    let started = Instant::now();
    let Some(device) = find(&args.device).await else {
        eprintln!("no device matching {:?} found", args.device);
        std::process::exit(2);
    };
    println!(
        "device: {} ({}) at {}:{}",
        device.name, device.model, device.host, device.port
    );
    let Some(local) = local_ip_towards(device.host) else {
        eprintln!("no route to the device");
        std::process::exit(2);
    };

    let mut config = MirrorConfig::new(
        device.host,
        device.port,
        local,
        VideoOffer {
            width: 1280,
            height: 720,
            fps: args.fps,
            max_bitrate: args.bitrate,
        },
    );
    config.target_delay_ms = args.delay_ms;
    config.adaptive_delay = args.adaptive;
    let session = match MirrorSession::start(config).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "could not start mirroring: {e} (fallback eligible: {})",
                e.can_fall_back()
            );
            std::process::exit(3);
        }
    };
    println!(
        "negotiated in {:?}; state {:?}",
        started.elapsed(),
        session.state()
    );

    let result = stream(&session, &args).await;
    println!("stopping");
    let _ = tokio::time::timeout(Duration::from_secs(4), session.stop()).await;
    println!("final state: {:?}", session.state());
    if let Err(e) = result {
        eprintln!("streaming ended with an error: {e}");
        std::process::exit(4);
    }
}

async fn stream(session: &MirrorSession, args: &Args) -> Result<(), String> {
    let kbps = args.bitrate / 1000;
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-re",
        "-f",
        "lavfi",
        "-i",
    ])
    .arg(format!("testsrc2=size=1280x720:rate={}", args.fps));
    if args.videotoolbox {
        cmd.args([
            "-c:v",
            "h264_videotoolbox",
            "-realtime",
            "1",
            "-prio_speed",
            "1",
            "-profile:v",
            "main",
            "-bf",
            "0",
        ])
        .args([
            "-b:v",
            &format!("{kbps}k"),
            "-g",
            &(args.fps * 2).to_string(),
        ])
        .args(["-bsf:v", "h264_metadata=aud=insert"]);
    } else {
        cmd.args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-tune",
            "zerolatency",
            "-profile:v",
            "main",
        ])
        .args([
            "-pix_fmt",
            "yuv420p",
            "-b:v",
            &format!("{kbps}k"),
            "-maxrate",
            &format!("{kbps}k"),
        ])
        .args(["-bufsize", &format!("{}k", kbps / 4)])
        .args([
            "-x264-params",
            &format!(
                "aud=1:repeat-headers=1:keyint={}:min-keyint={}:scenecut=0",
                args.fps * 2,
                args.fps * 2
            ),
        ]);
    }
    let mut ffmpeg = cmd
        .args(["-f", "h264", "pipe:1"])
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("cannot start ffmpeg: {e}"))?;
    let mut stdout = ffmpeg.stdout.take().ok_or("no ffmpeg output")?;

    let begin = Instant::now();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(args.seconds);
    let mut splitter = AuSplitter { buf: Vec::new() };
    let mut chunk = vec![0u8; 64 * 1024];
    let mut report = tokio::time::interval(Duration::from_secs(1));
    let mut sent = 0u64;
    let mut dropped = 0u64;
    let mut keyframe_requests = 0u64;
    let mut reached_playing = None;
    let mut ctrl_c = Box::pin(tokio::signal::ctrl_c());
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(deadline) => return Ok(()),
            _ = &mut ctrl_c => return Ok(()),
            n = stdout.read(&mut chunk) => {
                let n = n.map_err(|e| e.to_string())?;
                if n == 0 {
                    return Err("ffmpeg ended".into());
                }
                for au in splitter.push(&chunk[..n]) {
                    let key = has_idr(&au);
                    let pts_us = i64::try_from(begin.elapsed().as_micros()).unwrap_or(0);
                    match session.send_video(VideoFrame { annex_b: au, key, pts_us }) {
                        SendStatus::Queued => sent += 1,
                        SendStatus::Dropped => dropped += 1,
                        other => return Err(format!("send failed: {other:?}; session {:?}; stats ended {:?}", session.state(), session.stats().ended)),
                    }
                    if session.take_keyframe_request() {
                        keyframe_requests += 1;
                    }
                    tokio::task::yield_now().await;
                }
            }
            _ = report.tick() => {
                let state = session.state();
                if state == SessionState::Playing && reached_playing.is_none() {
                    reached_playing = Some(begin.elapsed());
                }
                if state.is_terminal() {
                    return Err(format!("session ended: {state:?}"));
                }
                let s = session.stats();
                let v = s.video.unwrap_or_default();
                println!(
                    "t={:>4.1}s state={:?} sent={sent} dropped={dropped} kfreq={keyframe_requests} | acked={} inflight={} queued={} pkts={} retx={} nack={} kick={} pli={} | rtt={} ack_p95={} recv_delay={}ms want_delay={}ms silence={}ms lost={}/256",
                    begin.elapsed().as_secs_f32(),
                    state,
                    v.acked_frame,
                    v.in_flight,
                    v.queued_packets,
                    v.packets_sent,
                    v.packets_retransmitted,
                    v.nack_packets,
                    v.kickstarts,
                    v.picture_loss_indications,
                    v.rtt_ms.map_or("-".into(), |r| format!("{r:.1}ms")),
                    s.ack_p95_ms.map_or("-".into(), |r| format!("{r:.0}ms")),
                    v.receiver_delay_ms,
                    v.target_delay_ms,
                    s.receiver_silence_ms.unwrap_or(0),
                    v.fraction_lost,
                );
            }
        }
    }
}
