//! Sender against a fake receiver over real loopback UDP, with loss and reorder injection.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![allow(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::similar_names,
    missing_docs
)]

use std::{
    net::{IpAddr, Ipv4Addr},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use cast_streaming::{
    AudioCodec, AudioFrame, AudioOffer, EndReason, OfferBuilder, SendStatus, Streamer,
    StreamerConfig, VideoFrame, VideoOffer,
    h264::{AnnexBConverter, split_annex_b},
    testkit::{FakeReceiver, FakeReceiverConfig, Fate, Impairment, ReceivedFrame, RxStreamConfig},
};

const SPS: [u8; 4] = [0x67, 0x64, 0x00, 0x1f];
const PPS: [u8; 3] = [0x68, 0xee, 0x3c];
const VIDEO_RX_SSRC: u32 = 900;
const AUDIO_RX_SSRC: u32 = 901;

/// Deterministic pseudo random bytes.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| (self.next() >> 24) as u8).collect()
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

struct Rig {
    streamer: Streamer,
    receiver: FakeReceiver,
    converter: AnnexBConverter,
    rng: Rng,
    expected: Vec<Vec<u8>>,
    audio_expected: Vec<Vec<u8>>,
    video_ssrc: u32,
}

struct RigOptions {
    audio: bool,
    impairment: Option<Impairment>,
    silence_timeout: Duration,
    adaptive: bool,
}

impl Default for RigOptions {
    fn default() -> Self {
        Self {
            audio: true,
            impairment: None,
            silence_timeout: Duration::from_secs(10),
            adaptive: true,
        }
    }
}

async fn rig(options: RigOptions) -> Rig {
    let builder = OfferBuilder {
        video: Some(VideoOffer {
            width: 1280,
            height: 720,
            fps: 30,
            max_bitrate: 4_000_000,
        }),
        audio: options.audio.then_some(AudioOffer {
            codec: AudioCodec::Opus,
            channels: 2,
            sample_rate: 48_000,
            bitrate: 128_000,
        }),
        target_delay_ms: 200,
        adaptive_delay: true,
    };
    let offer = builder.build(7).unwrap();
    let mut streams = vec![];
    // Play the receiver: read the OFFER, accept every stream, answer with its own SSRCs.
    let json: serde_json::Value = serde_json::from_str(offer.json()).unwrap();
    let offered = json["offer"]["supportedStreams"]
        .as_array()
        .unwrap()
        .clone();
    for (i, s) in offered.iter().enumerate() {
        streams.push(RxStreamConfig {
            sender_ssrc: u32::try_from(s["ssrc"].as_u64().unwrap()).unwrap(),
            receiver_ssrc: if i == 0 { VIDEO_RX_SSRC } else { AUDIO_RX_SSRC },
            cipher: cast_streaming::offer::parse_offer_cipher(s).unwrap(),
        });
    }
    let mut config = FakeReceiverConfig::new(streams);
    config.impairment = options.impairment;
    let receiver = FakeReceiver::start(config).await;
    let indexes: Vec<usize> = (0..offered.len()).collect();
    let ssrcs: Vec<u32> = vec![VIDEO_RX_SSRC, AUDIO_RX_SSRC][..offered.len()].to_vec();
    let answer = serde_json::json!({
        "type": "ANSWER", "seqNum": 7, "result": "ok",
        "answer": {"castMode": "mirroring", "udpPort": receiver.addr().port(),
                   "sendIndexes": indexes, "ssrcs": ssrcs, "receiverGetStatus": true}
    });
    let negotiated = offer.accept(&answer.to_string()).unwrap();
    let mut cfg = StreamerConfig::from_negotiated(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        &negotiated,
        4_000_000,
        200,
    );
    cfg.silence_timeout = options.silence_timeout;
    if !options.adaptive {
        cfg.adaptive_delay = None;
    }
    Rig {
        video_ssrc: u32::try_from(offered[0]["ssrc"].as_u64().unwrap()).unwrap(),
        audio_expected: Vec::new(),
        streamer: Streamer::start(cfg).await.unwrap(),
        receiver,
        converter: AnnexBConverter::new(&SPS, &PPS, 4).unwrap(),
        rng: Rng(0x9e37_79b9_7f4a_7c15),
        expected: Vec::new(),
    }
}

impl Rig {
    /// Sends one synthetic access unit; returns the Annex B bytes the receiver must reproduce.
    fn video(&mut self, index: usize, key: bool, size: usize) -> SendStatus {
        let nal_header = if key { 0x65 } else { 0x41 };
        let mut nal = vec![nal_header];
        nal.extend(self.rng.bytes(size));
        let mut avcc = u32::try_from(nal.len()).unwrap().to_be_bytes().to_vec();
        avcc.extend_from_slice(&nal);
        let annex_b = self.converter.convert(&avcc, key).unwrap();
        let status = self.streamer.send_video(VideoFrame {
            annex_b: annex_b.clone(),
            key,
            pts_us: i64::try_from(index).unwrap() * 8_000,
        });
        if status == SendStatus::Queued {
            self.expected.push(annex_b);
        }
        status
    }

    async fn run_video(&mut self, frames: usize, key_every: usize, base: usize) {
        for i in 0..frames {
            let key = i % key_every == 0;
            let size = if key {
                base * 8
            } else {
                base + self.rng.next() as usize % base
            };
            assert_eq!(self.video(i, key, size), SendStatus::Queued, "frame {i}");
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
    }

    async fn collect(&mut self, count: usize, wait: Duration) -> Vec<ReceivedFrame> {
        let mut out = Vec::new();
        let deadline = tokio::time::Instant::now() + wait;
        let video_ssrc = self.video_ssrc;
        while out.len() < count {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let Some(f) = self.receiver.next_frame(left).await else {
                break;
            };
            if f.sender_ssrc == video_ssrc {
                out.push(f);
            }
        }
        out
    }
}

/// Statistics are published ten times a second; give them time to catch up.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(300)).await;
}

fn assert_frames_match(got: &[ReceivedFrame], expected: &[Vec<u8>]) {
    assert_eq!(got.len(), expected.len(), "frame count");
    for (i, (g, e)) in got.iter().zip(expected).enumerate() {
        assert_eq!(g.frame_id, i64::try_from(i).unwrap(), "frame order");
        assert_eq!(&g.data, e, "frame {i} bytes");
    }
}

#[tokio::test]
async fn a_clean_link_delivers_every_frame_bit_exact_and_in_order() {
    let mut rig = rig(RigOptions {
        audio: false,
        ..RigOptions::default()
    })
    .await;
    rig.run_video(60, 30, 4000).await;
    let got = rig.collect(60, Duration::from_secs(3)).await;
    assert_frames_match(&got, &rig.expected);

    for f in &got {
        let nals = split_annex_b(&f.data);
        let types: Vec<u8> = nals.iter().map(|n| n[0] & 0x1f).collect();
        if f.key {
            assert_eq!(types, [7, 8, 5], "key frame carries SPS PPS IDR");
        } else {
            assert_eq!(types, [1]);
        }
    }
    assert!(got[0].key && got[30].key && !got[1].key);
    let ts: Vec<u32> = got.iter().map(|f| f.rtp_timestamp).collect();
    let step = ts[1].wrapping_sub(ts[0]);
    assert!(
        (700..=740).contains(&step),
        "90 kHz clock, 8 ms apart, got {step}"
    );
    assert!(ts.windows(2).all(|w| w[1].wrapping_sub(w[0]) < 10_000));

    settle().await;
    let stats = rig.receiver.stats();
    assert_eq!(stats.nack_fields_sent, 0, "no loss, no NACKs");
    assert!(!stats.sender_reports.is_empty(), "sender reports flow");
    let s = rig.streamer.stats().video.unwrap();
    assert_eq!(s.packets_retransmitted, 0);
    assert_eq!(s.frames_dropped, 0);
    assert!(s.acked_frame >= 55, "acked {}", s.acked_frame);
    assert!(
        s.rtt_ms.is_some(),
        "round trip measured from receiver reports"
    );
    assert!(s.rtt_ms.unwrap() < 200.0);
    assert_eq!(s.receiver_delay_ms, 200);
    rig.receiver.stop().await;
    rig.streamer.shutdown().await;
}

#[tokio::test]
async fn audio_and_video_share_the_socket_and_stay_separate() {
    let mut rig = rig(RigOptions::default()).await;
    for i in 0..40usize {
        rig.video(i, i == 0, 3000);
        for j in 0..3 {
            let data = rig.rng.bytes(120);
            let status = rig.streamer.send_audio(AudioFrame {
                data: data.clone(),
                pts_us: i64::try_from(i * 3 + j).unwrap() * 20_000,
            });
            assert_eq!(status, SendStatus::Queued);
            rig.audio_expected.push(data);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut video = Vec::new();
    let mut audio = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while video.len() < 40 || audio.len() < 120 {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let Some(f) = rig.receiver.next_frame(left).await else {
            break;
        };
        if f.sender_ssrc == rig.video_ssrc {
            video.push(f);
        } else {
            audio.push(f);
        }
    }
    assert_frames_match(&video, &rig.expected);
    assert_eq!(audio.len(), 120);
    for (a, e) in audio.iter().zip(&rig.audio_expected) {
        assert_eq!(&a.data, e);
        assert!(a.key, "audio frames are independent");
    }
    assert!(audio.windows(2).all(|w| w[1].frame_id == w[0].frame_id + 1));
    rig.receiver.stop().await;
    rig.streamer.shutdown().await;
}

fn lossy(percent: u64, seed: u64) -> Impairment {
    let mut rng = Rng(seed);
    let mut seen = std::collections::HashSet::new();
    Box::new(move |_, h| {
        // Only first transmissions are subject to loss so repair always converges quickly.
        let first = seen.insert((h.ssrc, h.frame_id, h.packet_id, h.rtp_timestamp));
        if first && rng.chance(percent) {
            Fate::Drop
        } else {
            Fate::Deliver
        }
    })
}

#[tokio::test]
async fn random_loss_is_repaired_by_nack_without_a_retransmit_storm() {
    let mut rig = rig(RigOptions {
        audio: false,
        impairment: Some(lossy(8, 42)),
        ..RigOptions::default()
    })
    .await;
    rig.run_video(90, 45, 6000).await;
    let got = rig.collect(90, Duration::from_secs(6)).await;
    assert_frames_match(&got, &rig.expected);

    settle().await;
    let net = rig.receiver.stats();
    let s = rig.streamer.stats().video.unwrap();
    assert!(net.dropped_by_network > 10, "the test really lost packets");
    assert!(s.packets_retransmitted >= net.dropped_by_network);
    let unique = s.packets_sent - s.packets_retransmitted;
    assert!(
        s.packets_retransmitted * 100 <= unique * 40,
        "retransmitted {} of {unique}: a storm",
        s.packets_retransmitted
    );
    assert!(
        net.duplicates * 100 <= net.packets_accepted * 25,
        "duplicates {}",
        net.duplicates
    );
    rig.receiver.stop().await;
    rig.streamer.shutdown().await;
}

#[tokio::test]
async fn a_frame_lost_completely_is_recovered() {
    let mut dropped = std::collections::HashSet::new();
    let impairment: Impairment = Box::new(move |_, h| {
        if h.frame_id == 3 && dropped.insert(h.packet_id) {
            Fate::Drop
        } else {
            Fate::Deliver
        }
    });
    let mut rig = rig(RigOptions {
        audio: false,
        impairment: Some(impairment),
        ..RigOptions::default()
    })
    .await;
    rig.run_video(12, 100, 3000).await;
    let got = rig.collect(12, Duration::from_secs(4)).await;
    assert_frames_match(&got, &rig.expected);
    rig.receiver.stop().await;
    rig.streamer.shutdown().await;
}

#[tokio::test]
async fn a_lost_final_packet_is_found_by_the_kickstart() {
    let mut once = true;
    let impairment: Impairment = Box::new(move |_, h| {
        if h.frame_id == 2 && h.packet_id == h.max_packet_id && once {
            once = false;
            Fate::Drop
        } else {
            Fate::Deliver
        }
    });
    let mut rig = rig(RigOptions {
        audio: false,
        impairment: Some(impairment),
        ..RigOptions::default()
    })
    .await;
    // Nothing follows frame 2, so only the sender's kickstart can reveal the hole.
    rig.run_video(3, 100, 3000).await;
    let got = rig.collect(3, Duration::from_secs(4)).await;
    assert_frames_match(&got, &rig.expected);
    settle().await;
    assert!(rig.streamer.stats().video.unwrap().kickstarts >= 1);
    rig.receiver.stop().await;
    rig.streamer.shutdown().await;
}

#[tokio::test]
async fn reordered_packets_cost_no_retransmissions() {
    let counter = Arc::new(AtomicUsize::new(0));
    let c = counter.clone();
    let impairment: Impairment = Box::new(move |_, _| {
        if c.fetch_add(1, Ordering::Relaxed) % 5 == 2 {
            Fate::Hold(3)
        } else {
            Fate::Deliver
        }
    });
    let mut rig = rig(RigOptions {
        audio: false,
        impairment: Some(impairment),
        ..RigOptions::default()
    })
    .await;
    rig.run_video(40, 20, 8000).await;
    let got = rig.collect(40, Duration::from_secs(4)).await;
    assert_frames_match(&got, &rig.expected);
    let net = rig.receiver.stats();
    assert!(net.reordered_by_network > 20);
    let seqs = net.sequences;
    assert!(
        seqs.windows(2).any(|w| w[1] < w[0]),
        "sequence numbers really arrived out of order"
    );
    rig.receiver.stop().await;
    rig.streamer.shutdown().await;
}

#[tokio::test]
async fn a_picture_loss_indication_asks_for_a_keyframe() {
    let mut rig = rig(RigOptions {
        audio: false,
        ..RigOptions::default()
    })
    .await;
    rig.run_video(3, 100, 2000).await;
    assert!(!rig.streamer.take_keyframe_request());
    rig.receiver.request_keyframe();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut asked = false;
    while tokio::time::Instant::now() < deadline && !asked {
        tokio::time::sleep(Duration::from_millis(20)).await;
        asked = rig.streamer.take_keyframe_request();
    }
    assert!(asked);
    assert!(
        !rig.streamer.take_keyframe_request(),
        "the request is consumed once"
    );
    rig.receiver.stop().await;
    rig.streamer.shutdown().await;
}

#[tokio::test]
async fn a_full_queue_drops_frames_and_demands_a_keyframe() {
    let mut rig = rig(RigOptions {
        audio: false,
        ..RigOptions::default()
    })
    .await;
    // The driver cannot run until this test awaits, so the bounded queue fills up.
    let mut statuses = Vec::new();
    for i in 0..20 {
        statuses.push(rig.video(i, i == 0, 500));
    }
    let queued = statuses
        .iter()
        .filter(|s| **s == SendStatus::Queued)
        .count();
    assert_eq!(queued, 8, "bounded queue");
    assert!(statuses.iter().skip(8).all(|s| *s == SendStatus::Dropped));
    assert!(rig.streamer.take_keyframe_request());
    assert_eq!(
        rig.video(100, false, 100),
        SendStatus::Dropped,
        "deltas refused until a key frame"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(rig.video(101, true, 100), SendStatus::Queued);
    assert_eq!(rig.video(102, false, 100), SendStatus::Queued);
    rig.receiver.stop().await;
    rig.streamer.shutdown().await;
}

#[tokio::test]
async fn heavy_loss_makes_the_sender_ask_for_more_playout_delay() {
    let mut rig = rig(RigOptions {
        audio: false,
        impairment: Some(lossy(15, 7)),
        ..RigOptions::default()
    })
    .await;
    rig.run_video(160, 60, 6000).await;
    let got = rig.collect(160, Duration::from_secs(8)).await;
    assert_frames_match(&got, &rig.expected);
    settle().await;
    let announced = rig.receiver.stats().delay_announcements;
    assert!(
        !announced.is_empty(),
        "delay change announced on frame headers"
    );
    assert!(announced.iter().all(|d| *d > 200));
    assert!(rig.streamer.stats().target_delay_ms.unwrap() > 200);
    rig.receiver.stop().await;
    rig.streamer.shutdown().await;
}

#[tokio::test]
async fn without_adaptation_the_delay_is_never_announced() {
    let mut rig = rig(RigOptions {
        audio: false,
        impairment: Some(lossy(15, 7)),
        adaptive: false,
        ..RigOptions::default()
    })
    .await;
    rig.run_video(60, 30, 5000).await;
    let got = rig.collect(60, Duration::from_secs(6)).await;
    assert_frames_match(&got, &rig.expected);
    assert_eq!(rig.receiver.stats().delay_announcements.len(), 0);
    rig.receiver.stop().await;
    rig.streamer.shutdown().await;
}

#[tokio::test]
async fn a_receiver_that_goes_silent_ends_the_session() {
    let mut rig = rig(RigOptions {
        audio: false,
        silence_timeout: Duration::from_millis(600),
        ..RigOptions::default()
    })
    .await;
    rig.run_video(3, 100, 1000).await;
    let _ = rig.collect(3, Duration::from_secs(2)).await;
    rig.receiver.stop().await;
    let owed = rig.streamer.send_video(VideoFrame {
        annex_b: vec![0, 0, 0, 1, 0x41, 1, 2, 3],
        key: false,
        pts_us: 99_000,
    });
    assert_eq!(
        owed,
        SendStatus::Queued,
        "owes an ack the receiver will never send"
    );
    let reason = tokio::time::timeout(Duration::from_secs(5), rig.streamer.closed())
        .await
        .expect("session must end");
    assert_eq!(reason, EndReason::ReceiverSilent);
    let status = rig.streamer.send_video(VideoFrame {
        annex_b: vec![0, 0, 0, 1, 0x65],
        key: true,
        pts_us: 0,
    });
    assert_eq!(status, SendStatus::Closed);
}

#[tokio::test]
async fn shutdown_is_prompt_and_idempotent_with_drop() {
    let rig = rig(RigOptions::default()).await;
    let started = std::time::Instant::now();
    rig.streamer.shutdown().await;
    assert!(started.elapsed() < Duration::from_millis(500));
    rig.receiver.stop().await;
}
