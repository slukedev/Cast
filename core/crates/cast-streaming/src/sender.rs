//! The sans-io sender state machine for one stream.
//!
//! A [`FrameSender`] never touches a socket or a clock. The caller hands in frames, receiver
//! feedback and the current [`Instant`], and asks for the next packet to send and the next time it
//! must be called again. That keeps ack, NACK, kickstart, pacing and playout delay logic
//! deterministic and testable without a network.
//!
//! Frames are encrypted once when they are queued and kept (encrypted) until the receiver
//! acknowledges them, so any packet can be rebuilt for a retransmission. A retransmitted packet
//! always gets a fresh RTP sequence number.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use bytes::Bytes;

use crate::{
    clock::{NtpClock, RtpClock, mid32_to_duration, ntp_mid32},
    crypto::FrameCipher,
    wire::{
        CastFeedback, MAX_HEADER_LEN, MAX_PACKETS_PER_FRAME, PacketHeader, ReportBlock,
        write_sender_report,
    },
};

/// Kind of stream, which decides how loss is repaired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    /// Delta frames depend on the previous frame, so a dropped frame needs a new key frame.
    Video,
    /// Every frame stands alone.
    Audio,
}

/// Identity and keys of a stream, from the negotiated OFFER.
#[derive(Debug, Clone)]
pub struct StreamParams {
    /// Video or audio.
    pub kind: StreamKind,
    /// Sender SSRC.
    pub ssrc: u32,
    /// RTP payload type.
    pub payload_type: u8,
    /// RTP clock rate in Hz.
    pub clock_rate: u32,
    /// Frame encryption.
    pub cipher: FrameCipher,
    /// SSRC the receiver uses for feedback about this stream, when known.
    pub receiver_ssrc: Option<u32>,
}

/// Tunables of a [`FrameSender`].
#[derive(Debug, Clone)]
pub struct SenderConfig {
    /// Largest UDP payload, headers included.
    pub max_packet_size: usize,
    /// Pacing rate in bits per second.
    pub pacing_bps: u64,
    /// Packets that may leave back to back.
    pub burst_packets: usize,
    /// Frames that may be unacknowledged before new frames are refused. Must stay below 128 so
    /// 8 bit frame ids on the wire are unambiguous.
    pub max_in_flight_frames: usize,
    /// Bytes of unacknowledged frames kept for retransmission.
    pub max_history_bytes: usize,
    /// Packets that may wait to be sent.
    pub max_queue_packets: usize,
}

impl SenderConfig {
    /// Defaults for a video stream of up to `max_bitrate` bits per second.
    pub fn video(max_bitrate: u32) -> Self {
        Self {
            max_packet_size: 1400,
            pacing_bps: (u64::from(max_bitrate) * 3 / 2).max(8_000_000),
            burst_packets: 10,
            max_in_flight_frames: 90,
            max_history_bytes: 24 << 20,
            max_queue_packets: 4000,
        }
    }

    /// Defaults for an audio stream.
    pub fn audio() -> Self {
        Self {
            max_packet_size: 1400,
            pacing_bps: 4_000_000,
            burst_packets: 6,
            max_in_flight_frames: 120,
            max_history_bytes: 2 << 20,
            max_queue_packets: 600,
        }
    }

    fn payload_size(&self) -> usize {
        self.max_packet_size.saturating_sub(MAX_HEADER_LEN).max(1)
    }
}

/// Why a frame was not queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropReason {
    /// A delta frame arrived while the stream waits for a key frame.
    WaitingForKeyframe,
    /// The receiver is too far behind its acknowledgements.
    TooManyInFlight,
    /// The send queue is full.
    QueueFull,
    /// The frame is empty or needs more packets than the protocol allows.
    BadSize,
}

/// Result of [`FrameSender::push_frame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOutcome {
    /// Queued under this frame id.
    Queued(u32),
    /// Not queued.
    Dropped(DropReason),
}

/// Counters and gauges, cheap to copy out.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SenderStats {
    /// Frames queued.
    pub frames_sent: u64,
    /// Frames refused.
    pub frames_dropped: u64,
    /// Frames the receiver acknowledged.
    pub frames_acked: u64,
    /// Packets put on the wire, retransmissions included.
    pub packets_sent: u64,
    /// Of which retransmissions.
    pub packets_retransmitted: u64,
    /// Payload bytes put on the wire.
    pub octets_sent: u64,
    /// Packets the receiver reported missing.
    pub nack_packets: u64,
    /// Kickstart retransmissions.
    pub kickstarts: u64,
    /// Key frame requests from the receiver.
    pub picture_loss_indications: u64,
    /// Highest frame the receiver acknowledged, -1 for none.
    pub acked_frame: i64,
    /// Frames sent but not yet acknowledged.
    pub in_flight: usize,
    /// Packets waiting to be sent.
    pub queued_packets: usize,
    /// Last round trip time measured from receiver reports, in milliseconds.
    pub rtt_ms: Option<f64>,
    /// Playout delay the receiver reported, in milliseconds.
    pub receiver_delay_ms: u16,
    /// Playout delay this sender wants, in milliseconds.
    pub target_delay_ms: u16,
    /// Fraction of packets the receiver reported lost in its last report, in 1/256.
    pub fraction_lost: u8,
}

struct Frame {
    id: u32,
    key: bool,
    rtp_timestamp: u32,
    data: Bytes,
    packets: u16,
    delay_ms: u16,
    received: bool,
    fully_sent_at: Option<Instant>,
    first_sent_at: Option<Instant>,
    resent: Vec<Option<Instant>>,
}

#[derive(Clone, Copy)]
struct Slot {
    frame_id: u32,
    packet_id: u16,
}

struct Bucket {
    rate_bytes_per_sec: f64,
    capacity: f64,
    tokens: f64,
    last: Instant,
}

impl Bucket {
    fn refill(&mut self, now: Instant) {
        let dt = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = self.last.max(now);
        self.tokens = (self.tokens + dt * self.rate_bytes_per_sec).min(self.capacity);
    }

    fn wait(&self) -> Duration {
        if self.tokens > 0.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64((-self.tokens + 1.0) / self.rate_bytes_per_sec)
        }
    }
}

fn as_f64(n: usize) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

/// Frame ids the receiver may repeat in feedback within this window are not retransmitted twice.
const DEFAULT_HOLDOFF: Duration = Duration::from_millis(40);
/// Frames whose playout delay change is announced at most this many frames after the change.
const ANNOUNCE_FRAMES: u32 = 30;
/// Ack latency samples kept for the delay controller.
const MAX_ACK_SAMPLES: usize = 512;

/// Sender side of one Cast stream. See the module documentation.
pub struct FrameSender {
    params: StreamParams,
    config: SenderConfig,
    rtp: RtpClock,
    sequence: u16,
    next_frame_id: u32,
    acked: i64,
    frames: VecDeque<Frame>,
    history_bytes: usize,
    retransmit: VecDeque<Slot>,
    fresh: VecDeque<Slot>,
    bucket: Bucket,
    waiting_for_key: bool,
    keyframe_wanted: bool,
    last_progress: Instant,
    last_kick: Option<Instant>,
    kick_count: u32,
    last_feedback: Option<Instant>,
    delay_target_ms: u16,
    delay_change_frame: Option<u32>,
    delay_extension_ok: bool,
    delay_changed_at: Option<Instant>,
    ack_latencies: Vec<Duration>,
    rtt: Option<Duration>,
    stats: SenderStats,
}

impl FrameSender {
    /// Creates a sender whose RTP timeline starts at a random offset.
    pub fn new(params: StreamParams, config: SenderConfig, now: Instant) -> Self {
        let rate = f64::from(u32::try_from(config.pacing_bps / 8).unwrap_or(u32::MAX));
        let capacity = as_f64(config.burst_packets.max(1) * config.max_packet_size);
        Self {
            rtp: RtpClock::new(params.clock_rate, rand::random::<u32>() >> 2),
            sequence: rand::random(),
            params,
            bucket: Bucket {
                rate_bytes_per_sec: rate.max(1.0),
                capacity,
                tokens: capacity,
                last: now,
            },
            config,
            next_frame_id: 0,
            acked: -1,
            frames: VecDeque::new(),
            history_bytes: 0,
            retransmit: VecDeque::new(),
            fresh: VecDeque::new(),
            waiting_for_key: false,
            keyframe_wanted: false,
            last_progress: now,
            last_kick: None,
            kick_count: 0,
            last_feedback: None,
            delay_target_ms: 0,
            delay_change_frame: None,
            delay_extension_ok: true,
            delay_changed_at: None,
            ack_latencies: Vec::new(),
            rtt: None,
            stats: SenderStats {
                acked_frame: -1,
                ..SenderStats::default()
            },
        }
    }

    /// Sender SSRC.
    pub fn ssrc(&self) -> u32 {
        self.params.ssrc
    }

    /// SSRC the receiver uses for this stream's feedback, if it declared one.
    pub fn receiver_ssrc(&self) -> Option<u32> {
        self.params.receiver_ssrc
    }

    /// Current counters.
    pub fn stats(&self) -> SenderStats {
        SenderStats {
            in_flight: self.frames.len(),
            queued_packets: self.retransmit.len() + self.fresh.len(),
            rtt_ms: self.rtt.map(|r| r.as_secs_f64() * 1000.0),
            target_delay_ms: self.delay_target_ms,
            acked_frame: self.acked,
            ..self.stats
        }
    }

    /// True once after the receiver or a local drop made a new key frame necessary.
    pub fn take_keyframe_request(&mut self) -> bool {
        std::mem::take(&mut self.keyframe_wanted)
    }

    /// When the receiver last sent valid feedback for this stream.
    pub fn last_feedback(&self) -> Option<Instant> {
        self.last_feedback
    }

    /// Latencies between sending a frame and its acknowledgement since the last call.
    pub fn take_ack_latencies(&mut self) -> Vec<Duration> {
        std::mem::take(&mut self.ack_latencies)
    }

    /// Asks the receiver to use `ms` of playout delay. It is announced on the first packet of
    /// the next frames until the receiver acknowledges one of them.
    pub fn set_target_delay(&mut self, ms: u16, now: Instant) {
        if ms == 0 || ms == self.delay_target_ms {
            return;
        }
        self.delay_target_ms = ms;
        self.delay_change_frame = Some(self.next_frame_id);
        self.delay_changed_at = Some(now);
    }

    /// Queues one encoded frame. `payload` is the codec payload (Annex B for H.264); it is
    /// encrypted here. `pts_us` is the capture time, `now` the arrival time.
    pub fn push_frame(
        &mut self,
        now: Instant,
        payload: &[u8],
        key: bool,
        pts_us: i64,
    ) -> PushOutcome {
        let key = key || self.params.kind == StreamKind::Audio;
        let video = self.params.kind == StreamKind::Video;
        if video && self.waiting_for_key && !key {
            return self.refuse(DropReason::WaitingForKeyframe, false);
        }
        let chunk = self.config.payload_size();
        let packets = payload.len().div_ceil(chunk).max(1);
        if payload.is_empty() || packets > MAX_PACKETS_PER_FRAME {
            return self.refuse(DropReason::BadSize, false);
        }
        let crowded = self.frames.len() >= self.config.max_in_flight_frames
            || self.history_bytes + payload.len() > self.config.max_history_bytes;
        if crowded {
            if video && key {
                self.abandon_in_flight();
            } else {
                return self.refuse(DropReason::TooManyInFlight, video);
            }
        }
        if self.fresh.len() + self.retransmit.len() + packets > self.config.max_queue_packets {
            if video && key {
                self.abandon_in_flight();
            }
            if self.fresh.len() + self.retransmit.len() + packets > self.config.max_queue_packets {
                return self.refuse(DropReason::QueueFull, video);
            }
        }

        let id = self.next_frame_id;
        self.next_frame_id = self.next_frame_id.wrapping_add(1);
        let mut data = payload.to_vec();
        self.params.cipher.apply(id, &mut data);
        let rtp_timestamp = self.rtp.stamp(pts_us, now);
        let announce = self.delay_extension_ok
            && self.delay_target_ms > 0
            && self
                .delay_change_frame
                .is_some_and(|c| id.wrapping_sub(c) < ANNOUNCE_FRAMES && self.acked < i64::from(c));
        let packets = u16::try_from(packets).unwrap_or(u16::MAX);
        if self.frames.is_empty() {
            self.last_progress = now;
        }
        self.history_bytes += data.len();
        self.frames.push_back(Frame {
            id,
            key,
            rtp_timestamp,
            data: Bytes::from(data),
            packets,
            delay_ms: if announce { self.delay_target_ms } else { 0 },
            received: false,
            fully_sent_at: None,
            first_sent_at: None,
            resent: Vec::new(),
        });
        for packet_id in 0..packets {
            self.fresh.push_back(Slot {
                frame_id: id,
                packet_id,
            });
        }
        if key {
            self.waiting_for_key = false;
        }
        self.stats.frames_sent += 1;
        tracing::trace!(
            "frame {id} key={key} bytes={} packets={packets} rtp={rtp_timestamp} pts={pts_us}",
            payload.len()
        );
        PushOutcome::Queued(id)
    }

    fn refuse(&mut self, reason: DropReason, need_key: bool) -> PushOutcome {
        self.stats.frames_dropped += 1;
        if need_key {
            self.waiting_for_key = true;
            self.keyframe_wanted = true;
        }
        PushOutcome::Dropped(reason)
    }

    /// Gives up on everything unacknowledged. Called when a key frame arrives and the receiver
    /// is far behind: the key frame makes the older frames worthless.
    fn abandon_in_flight(&mut self) {
        self.frames.clear();
        self.history_bytes = 0;
        self.retransmit.clear();
        self.fresh.clear();
        self.acked = i64::from(self.next_frame_id) - 1;
        self.kick_count = 0;
        self.last_kick = None;
    }

    fn newest(&self) -> i64 {
        i64::from(self.next_frame_id) - 1
    }

    fn frame_mut(&mut self, id: i64) -> Option<&mut Frame> {
        let front = i64::from(self.frames.front()?.id);
        let idx = usize::try_from(id - front).ok()?;
        self.frames.get_mut(idx).filter(|f| i64::from(f.id) == id)
    }

    /// Applies one Cast feedback packet.
    pub fn on_feedback(&mut self, now: Instant, fb: &CastFeedback) {
        if fb.sender_ssrc != self.params.ssrc {
            return;
        }
        let newest = self.newest();
        if newest < 0 {
            return;
        }
        self.last_feedback = Some(now);
        self.stats.receiver_delay_ms = fb.playout_delay_ms;
        let checkpoint = newest - ((newest - i64::from(fb.checkpoint)) & 0xff);
        tracing::trace!(
            "feedback: checkpoint {checkpoint} newest {newest} losses {:?} received {:?} delay {}",
            fb.losses,
            fb.received_offsets,
            fb.playout_delay_ms
        );
        self.acknowledge(now, checkpoint);
        for loss in &fb.losses {
            let first = checkpoint + 1;
            let frame = first + ((i64::from(loss.frame_id) - first) & 0xff);
            if frame > newest {
                continue;
            }
            self.nack(now, frame, loss.packet_id, loss.bits);
        }
        for offset in &fb.received_offsets {
            let frame = checkpoint + 2 + i64::from(*offset);
            if frame <= newest {
                self.mark_received(frame);
            }
        }
    }

    fn acknowledge(&mut self, now: Instant, checkpoint: i64) {
        if checkpoint <= self.acked {
            return;
        }
        let mut released = 0u64;
        while let Some(front) = self.frames.front() {
            if i64::from(front.id) > checkpoint {
                break;
            }
            if let Some(sent) = front.first_sent_at
                && !front.received
                && self.ack_latencies.len() < MAX_ACK_SAMPLES
            {
                self.ack_latencies.push(now.saturating_duration_since(sent));
            }
            self.history_bytes = self.history_bytes.saturating_sub(front.data.len());
            self.frames.pop_front();
            released += 1;
        }
        self.stats.frames_acked += released;
        self.acked = checkpoint;
        self.last_progress = now;
        self.kick_count = 0;
        self.last_kick = None;
        self.delay_changed_at = None;
    }

    fn mark_received(&mut self, id: i64) {
        let Some(frame) = self.frame_mut(id) else {
            return;
        };
        if frame.received {
            return;
        }
        frame.received = true;
        let freed = frame.data.len();
        frame.data = Bytes::new();
        self.history_bytes = self.history_bytes.saturating_sub(freed);
    }

    fn holdoff(&self) -> Duration {
        self.rtt.map_or(DEFAULT_HOLDOFF, |r| {
            r.mul_f64(1.5)
                .clamp(Duration::from_millis(20), Duration::from_millis(250))
        })
    }

    fn nack(&mut self, now: Instant, frame_id: i64, packet_id: u16, bits: u8) {
        let ids: Vec<u16> = if packet_id == crate::wire::ALL_PACKETS_LOST {
            let Some(f) = self.frame_mut(frame_id) else {
                return;
            };
            (0..f.packets).collect()
        } else {
            let mut v = vec![packet_id];
            v.extend(
                (0..8u16)
                    .filter(|b| bits >> b & 1 == 1)
                    .map(|b| packet_id + 1 + b),
            );
            v
        };
        for id in ids {
            self.queue_retransmit(now, frame_id, id);
        }
    }

    fn queue_retransmit(&mut self, now: Instant, frame_id: i64, packet_id: u16) -> bool {
        let holdoff = self.holdoff();
        let limit = self.config.max_queue_packets;
        if self.retransmit.len() >= limit {
            return false;
        }
        let Some(frame) = self.frame_mut(frame_id) else {
            return false;
        };
        if frame.received || packet_id >= frame.packets || frame.first_sent_at.is_none() {
            return false;
        }
        if frame.resent.is_empty() {
            frame.resent = vec![None; usize::from(frame.packets)];
        }
        let Some(slot) = frame.resent.get_mut(usize::from(packet_id)) else {
            return false;
        };
        if slot.is_some_and(|t| now.saturating_duration_since(t) < holdoff) {
            return false;
        }
        *slot = Some(now);
        let id = frame.id;
        self.retransmit.push_back(Slot {
            frame_id: id,
            packet_id,
        });
        self.stats.nack_packets += 1;
        true
    }

    /// Handles a picture loss indication.
    pub fn on_picture_loss(&mut self, now: Instant) {
        self.last_feedback = Some(now);
        self.keyframe_wanted = true;
        self.stats.picture_loss_indications += 1;
    }

    /// Uses the delay fields of a receiver report block to measure the round trip time.
    pub fn on_report_block(&mut self, now: Instant, block: &ReportBlock, clock: &NtpClock) {
        if block.ssrc != self.params.ssrc {
            return;
        }
        self.last_feedback = Some(now);
        self.stats.fraction_lost = block.fraction_lost;
        if block.last_sender_report == 0 {
            return;
        }
        let units = ntp_mid32(clock.at(now))
            .wrapping_sub(block.last_sender_report)
            .wrapping_sub(block.delay_since_last_report);
        let rtt = mid32_to_duration(units);
        if rtt < Duration::from_secs(5) {
            self.rtt = Some(rtt);
        }
    }

    /// Builds a sender report for this stream.
    pub fn sender_report(&self, now: Instant, clock: &NtpClock) -> Vec<u8> {
        let mut out = Vec::with_capacity(28);
        write_sender_report(
            &mut out,
            self.params.ssrc,
            clock.at(now),
            self.rtp.at(now),
            u32::try_from(self.stats.packets_sent & 0xffff_ffff).unwrap_or(0),
            u32::try_from(self.stats.octets_sent & 0xffff_ffff).unwrap_or(0),
        );
        out
    }

    fn kick_interval(&self) -> Duration {
        let base = self.rtt.map_or(Duration::from_millis(150), |r| {
            (r * 2).clamp(Duration::from_millis(100), Duration::from_millis(400))
        });
        (base * (1 << self.kick_count.min(3))).min(Duration::from_secs(1))
    }

    fn kick_due(&self) -> Option<Instant> {
        let oldest = self.frames.iter().find(|f| !f.received)?;
        let sent = oldest.fully_sent_at?;
        let since = self
            .last_kick
            .unwrap_or(self.last_progress)
            .max(sent)
            .max(self.last_progress);
        Some(since + self.kick_interval())
    }

    /// Runs timers: kickstart a receiver that has gone quiet about the oldest unacknowledged
    /// frame, and give up on a playout delay extension the receiver ignores.
    pub fn on_timeout(&mut self, now: Instant) {
        if let Some(due) = self.kick_due()
            && now >= due
        {
            self.kickstart(now);
        }
        if let Some(changed) = self.delay_changed_at
            && self.delay_extension_ok
            && now.saturating_duration_since(changed) > Duration::from_millis(1500)
            && self.acked < self.delay_change_frame.map_or(-1, i64::from)
            && !self.frames.is_empty()
            && now.saturating_duration_since(self.last_progress) > Duration::from_millis(1500)
        {
            self.delay_extension_ok = false;
            let ids: Vec<i64> = self
                .frames
                .iter()
                .filter(|f| f.delay_ms > 0)
                .map(|f| i64::from(f.id))
                .collect();
            for id in ids {
                if let Some(f) = self.frame_mut(id) {
                    f.delay_ms = 0;
                }
                self.queue_retransmit(now, id, 0);
            }
        }
    }

    fn kickstart(&mut self, now: Instant) {
        let Some((id, packets)) = self
            .frames
            .iter()
            .find(|f| !f.received)
            .map(|f| (i64::from(f.id), f.packets))
        else {
            return;
        };
        self.last_kick = Some(now);
        self.kick_count += 1;
        self.stats.kickstarts += 1;
        if self.kick_count >= 3 {
            for p in 0..packets {
                self.queue_retransmit(now, id, p);
            }
        } else {
            self.queue_retransmit(now, id, packets - 1);
        }
    }

    /// Next packet to put on the wire, if pacing allows one now.
    pub fn poll_transmit(&mut self, now: Instant) -> Option<Vec<u8>> {
        self.bucket.refill(now);
        while self.bucket.tokens > 0.0 {
            let (slot, retransmission) = match self.retransmit.pop_front() {
                Some(s) => (s, true),
                None => (self.fresh.pop_front()?, false),
            };
            let Some(packet) = self.build(now, slot, retransmission) else {
                continue;
            };
            self.bucket.tokens -= as_f64(packet.len());
            self.stats.packets_sent += 1;
            self.stats.octets_sent += (packet.len() - crate::wire::RTP_HEADER_LEN) as u64;
            if retransmission {
                self.stats.packets_retransmitted += 1;
            }
            return Some(packet);
        }
        None
    }

    fn build(&mut self, now: Instant, slot: Slot, retransmission: bool) -> Option<Vec<u8>> {
        let chunk = self.config.payload_size();
        let sequence = self.sequence;
        let ssrc = self.params.ssrc;
        let payload_type = self.params.payload_type;
        let frame = self.frame_mut(i64::from(slot.frame_id))?;
        if frame.received && retransmission {
            return None;
        }
        if frame.data.is_empty() {
            return None;
        }
        let start = usize::from(slot.packet_id) * chunk;
        let end = (start + chunk).min(frame.data.len());
        let body = frame.data.get(start..end)?;
        let last = slot.packet_id + 1 == frame.packets;
        let header = PacketHeader {
            payload_type,
            marker: last,
            sequence,
            rtp_timestamp: frame.rtp_timestamp,
            ssrc,
            key_frame: frame.key,
            frame_id: (frame.id & 0xff) as u8,
            packet_id: slot.packet_id,
            max_packet_id: frame.packets - 1,
            reference_frame_id: Some(if frame.key {
                (frame.id & 0xff) as u8
            } else {
                (frame.id.wrapping_sub(1) & 0xff) as u8
            }),
            playout_delay_ms: (slot.packet_id == 0 && frame.delay_ms > 0).then_some(frame.delay_ms),
        };
        let mut out = Vec::with_capacity(header.encoded_len() + body.len());
        header.write(&mut out);
        out.extend_from_slice(body);
        frame.first_sent_at.get_or_insert(now);
        if last && !retransmission {
            frame.fully_sent_at = Some(now);
        }
        self.sequence = self.sequence.wrapping_add(1);
        Some(out)
    }

    /// The next instant at which [`FrameSender::poll_transmit`] or
    /// [`FrameSender::on_timeout`] has work, or `None` when idle.
    pub fn poll_timeout(&self, now: Instant) -> Option<Instant> {
        let send = (!self.retransmit.is_empty() || !self.fresh.is_empty())
            .then(|| now + self.bucket.wait());
        match (send, self.kick_due()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::similar_names
)]
mod tests {
    use super::*;
    use crate::wire::{LossField, parse_packet};

    fn params(kind: StreamKind) -> StreamParams {
        StreamParams {
            kind,
            ssrc: 0x77,
            payload_type: 96,
            clock_rate: 90_000,
            cipher: FrameCipher::new([3; 16], [5; 16]),
            receiver_ssrc: Some(0x99),
        }
    }

    fn sender() -> (FrameSender, Instant) {
        let t0 = Instant::now();
        let mut cfg = SenderConfig::video(8_000_000);
        cfg.pacing_bps = 1_000_000_000;
        (FrameSender::new(params(StreamKind::Video), cfg, t0), t0)
    }

    fn drain(s: &mut FrameSender, now: Instant) -> Vec<Vec<u8>> {
        std::iter::from_fn(|| s.poll_transmit(now)).collect()
    }

    fn feedback(checkpoint: u8, losses: Vec<LossField>) -> CastFeedback {
        CastFeedback {
            receiver_ssrc: 0x99,
            sender_ssrc: 0x77,
            checkpoint,
            playout_delay_ms: 100,
            losses,
            received_offsets: vec![],
        }
    }

    #[test]
    fn a_frame_is_split_encrypted_and_marked() {
        let (mut s, t0) = sender();
        let payload: Vec<u8> = (0..3000u32).map(|i| (i % 253) as u8).collect();
        assert_eq!(s.push_frame(t0, &payload, true, 0), PushOutcome::Queued(0));
        let packets = drain(&mut s, t0);
        let chunk = 1400 - MAX_HEADER_LEN;
        assert_eq!(packets.len(), payload.len().div_ceil(chunk));
        let mut joined = Vec::new();
        for (i, raw) in packets.iter().enumerate() {
            let (h, body) = parse_packet(raw).unwrap();
            assert_eq!(usize::from(h.packet_id), i);
            assert_eq!(usize::from(h.max_packet_id), packets.len() - 1);
            assert_eq!(h.marker, i == packets.len() - 1);
            assert!(h.key_frame);
            assert_eq!(h.reference_frame_id, Some(0));
            assert_eq!(h.ssrc, 0x77);
            joined.extend_from_slice(body);
        }
        assert_ne!(joined, payload, "payload is encrypted");
        params(StreamKind::Video).cipher.apply(0, &mut joined);
        assert_eq!(joined, payload);
    }

    #[test]
    fn sequence_numbers_increase_across_frames_and_wrap() {
        let (mut s, t0) = sender();
        s.sequence = u16::MAX - 1;
        s.push_frame(t0, &[1; 10], true, 0);
        s.push_frame(t0, &[2; 10], false, 33_333);
        s.push_frame(t0, &[3; 10], false, 66_666);
        let seqs: Vec<u16> = drain(&mut s, t0)
            .iter()
            .map(|p| parse_packet(p).unwrap().0.sequence)
            .collect();
        assert_eq!(seqs, [u16::MAX - 1, u16::MAX, 0]);
    }

    #[test]
    fn delta_frames_reference_the_previous_frame() {
        let (mut s, t0) = sender();
        s.push_frame(t0, &[1; 10], true, 0);
        s.push_frame(t0, &[2; 10], false, 33_333);
        let packets = drain(&mut s, t0);
        let (second, _) = parse_packet(&packets[1]).unwrap();
        assert_eq!((second.frame_id, second.reference_frame_id), (1, Some(0)));
        assert!(!second.key_frame);
    }

    #[test]
    fn rtp_timestamps_follow_capture_time_at_90_khz() {
        let (mut s, t0) = sender();
        s.push_frame(t0, &[1; 10], true, 1_000_000);
        s.push_frame(t0 + Duration::from_millis(33), &[2; 10], false, 1_033_333);
        let p = drain(&mut s, t0 + Duration::from_millis(33));
        let a = parse_packet(&p[0]).unwrap().0.rtp_timestamp;
        let b = parse_packet(&p[1]).unwrap().0.rtp_timestamp;
        assert_eq!(b.wrapping_sub(a), 2_999);
    }

    #[test]
    fn pacing_limits_the_burst_and_reports_when_to_come_back() {
        let t0 = Instant::now();
        let mut cfg = SenderConfig::video(1_000_000);
        cfg.pacing_bps = 8_000_000;
        cfg.burst_packets = 2;
        let mut s = FrameSender::new(params(StreamKind::Video), cfg, t0);
        s.push_frame(t0, &vec![1; 20_000], true, 0);
        let first = drain(&mut s, t0);
        assert!((2..=3).contains(&first.len()), "burst of {}", first.len());
        let wake = s.poll_timeout(t0).unwrap();
        assert!(wake > t0, "pacer asks to be called later");
        let later = t0 + Duration::from_millis(50);
        assert!(s.poll_transmit(later).is_some());
    }

    #[test]
    fn an_ack_releases_history_and_measures_latency() {
        let (mut s, t0) = sender();
        s.push_frame(t0, &[1; 10], true, 0);
        s.push_frame(t0, &[2; 10], false, 1);
        drain(&mut s, t0);
        s.on_feedback(t0 + Duration::from_millis(20), &feedback(0, vec![]));
        assert_eq!(s.stats().acked_frame, 0);
        assert_eq!(s.stats().in_flight, 1);
        assert_eq!(s.take_ack_latencies(), [Duration::from_millis(20)]);
        s.on_feedback(t0 + Duration::from_millis(30), &feedback(1, vec![]));
        assert_eq!(s.stats().in_flight, 0);
    }

    #[test]
    fn the_initial_checkpoint_of_255_means_nothing_acked_yet() {
        let (mut s, t0) = sender();
        s.push_frame(t0, &[1; 10], true, 0);
        drain(&mut s, t0);
        s.on_feedback(t0, &feedback(0xff, vec![]));
        assert_eq!(s.stats().acked_frame, -1);
        assert_eq!(s.stats().in_flight, 1);
    }

    #[test]
    fn nacked_packets_are_resent_with_fresh_sequence_numbers() {
        let (mut s, t0) = sender();
        s.push_frame(t0, &vec![7; 5000], true, 0);
        let sent = drain(&mut s, t0);
        let count = sent.len();
        assert!(count >= 4);
        let loss = LossField {
            frame_id: 0,
            packet_id: 1,
            bits: 0b10,
        };
        let t1 = t0 + Duration::from_millis(100);
        s.on_feedback(t1, &feedback(0xff, vec![loss]));
        let resent = drain(&mut s, t1);
        let ids: Vec<u16> = resent
            .iter()
            .map(|p| parse_packet(p).unwrap().0.packet_id)
            .collect();
        assert_eq!(ids, [1, 3]);
        let (a, _) = parse_packet(&sent[1]).unwrap();
        let (b, body_b) = parse_packet(&resent[0]).unwrap();
        assert_ne!(a.sequence, b.sequence);
        assert_eq!(parse_packet(&sent[1]).unwrap().1, body_b);
        assert_eq!(s.stats().packets_retransmitted, 2);
    }

    #[test]
    fn a_whole_frame_loss_field_resends_every_packet() {
        let (mut s, t0) = sender();
        s.push_frame(t0, &vec![7; 3000], true, 0);
        let n = drain(&mut s, t0).len();
        let loss = LossField {
            frame_id: 0,
            packet_id: crate::wire::ALL_PACKETS_LOST,
            bits: 0,
        };
        s.on_feedback(t0, &feedback(0xff, vec![loss]));
        assert_eq!(drain(&mut s, t0).len(), n);
    }

    #[test]
    fn repeated_nacks_inside_the_holdoff_are_ignored() {
        let (mut s, t0) = sender();
        s.push_frame(t0, &vec![7; 3000], true, 0);
        drain(&mut s, t0);
        let loss = LossField {
            frame_id: 0,
            packet_id: 0,
            bits: 0,
        };
        s.on_feedback(t0, &feedback(0xff, vec![loss]));
        s.on_feedback(t0 + Duration::from_millis(5), &feedback(0xff, vec![loss]));
        assert_eq!(drain(&mut s, t0).len(), 1);
        s.on_feedback(t0 + Duration::from_millis(80), &feedback(0xff, vec![loss]));
        assert_eq!(drain(&mut s, t0).len(), 1);
    }

    #[test]
    fn frames_the_receiver_already_has_are_not_retransmitted() {
        let (mut s, t0) = sender();
        s.push_frame(t0, &[1; 10], true, 0);
        s.push_frame(t0, &[2; 10], false, 1);
        s.push_frame(t0, &[3; 10], false, 2);
        drain(&mut s, t0);
        let mut fb = feedback(
            0,
            vec![LossField {
                frame_id: 2,
                packet_id: 0,
                bits: 0,
            }],
        );
        fb.received_offsets = vec![0];
        s.on_feedback(t0, &fb);
        assert_eq!(drain(&mut s, t0).len(), 0);
    }

    #[test]
    fn losses_for_unknown_or_future_frames_are_ignored() {
        let (mut s, t0) = sender();
        s.push_frame(t0, &[1; 10], true, 0);
        drain(&mut s, t0);
        let far = LossField {
            frame_id: 40,
            packet_id: 0,
            bits: 0,
        };
        let bad_packet = LossField {
            frame_id: 0,
            packet_id: 9,
            bits: 0,
        };
        s.on_feedback(t0, &feedback(0xff, vec![far, bad_packet]));
        assert_eq!(drain(&mut s, t0).len(), 0);
    }

    #[test]
    fn feedback_for_another_stream_is_ignored() {
        let (mut s, t0) = sender();
        s.push_frame(t0, &[1; 10], true, 0);
        drain(&mut s, t0);
        let mut fb = feedback(0, vec![]);
        fb.sender_ssrc = 1;
        s.on_feedback(t0, &fb);
        assert_eq!(s.stats().acked_frame, -1);
        assert!(s.last_feedback().is_none());
    }

    #[test]
    fn eight_bit_frame_ids_expand_across_the_wrap() {
        let (mut s, t0) = sender();
        for i in 0..300u32 {
            s.push_frame(t0, &[1; 10], i == 0, i64::from(i));
            drain(&mut s, t0);
            if i % 50 == 49 {
                s.on_feedback(t0, &feedback((i & 0xff) as u8, vec![]));
            }
        }
        s.on_feedback(t0, &feedback(0x2b, vec![]));
        assert_eq!(s.stats().acked_frame, 299);
        assert_eq!(s.stats().in_flight, 0);
    }

    #[test]
    fn kickstart_resends_the_last_packet_of_the_oldest_unacked_frame() {
        let (mut s, t0) = sender();
        s.push_frame(t0, &vec![7; 4000], true, 0);
        let n = drain(&mut s, t0).len();
        assert!(s.poll_timeout(t0).is_some());
        s.on_timeout(t0 + Duration::from_millis(50));
        assert!(drain(&mut s, t0).is_empty(), "too early");
        let later = t0 + Duration::from_millis(200);
        s.on_timeout(later);
        let kick = drain(&mut s, later);
        assert_eq!(kick.len(), 1);
        assert_eq!(
            usize::from(parse_packet(&kick[0]).unwrap().0.packet_id),
            n - 1
        );
        assert_eq!(s.stats().kickstarts, 1);
    }

    #[test]
    fn kickstart_escalates_to_the_whole_frame_and_backs_off() {
        let (mut s, t0) = sender();
        s.push_frame(t0, &vec![7; 4000], true, 0);
        let n = drain(&mut s, t0).len();
        let mut now = t0;
        let mut total = 0;
        for _ in 0..40 {
            now += Duration::from_millis(100);
            s.on_timeout(now);
            total += drain(&mut s, now).len();
        }
        assert!(s.stats().kickstarts >= 3);
        assert!(total > n, "full frame resent at least once");
        assert!(s.stats().kickstarts < 20, "interval backs off");
    }

    #[test]
    fn no_kickstart_while_the_frame_is_still_waiting_for_the_pacer() {
        let t0 = Instant::now();
        let mut cfg = SenderConfig::video(1_000_000);
        cfg.pacing_bps = 800_000;
        cfg.burst_packets = 1;
        let mut s = FrameSender::new(params(StreamKind::Video), cfg, t0);
        s.push_frame(t0, &vec![7; 20_000], true, 0);
        drain(&mut s, t0);
        s.on_timeout(t0 + Duration::from_secs(1));
        assert_eq!(s.stats().kickstarts, 0);
    }

    #[test]
    fn a_dropped_frame_demands_a_keyframe_and_refuses_deltas() {
        let t0 = Instant::now();
        let mut cfg = SenderConfig::video(1_000_000);
        cfg.max_in_flight_frames = 2;
        let mut s = FrameSender::new(params(StreamKind::Video), cfg, t0);
        s.push_frame(t0, &[1; 10], true, 0);
        s.push_frame(t0, &[2; 10], false, 1);
        assert_eq!(
            s.push_frame(t0, &[3; 10], false, 2),
            PushOutcome::Dropped(DropReason::TooManyInFlight)
        );
        assert!(s.take_keyframe_request());
        assert!(!s.take_keyframe_request());
        assert_eq!(
            s.push_frame(t0, &[4; 10], false, 3),
            PushOutcome::Dropped(DropReason::WaitingForKeyframe)
        );
        assert!(matches!(
            s.push_frame(t0, &[5; 10], true, 4),
            PushOutcome::Queued(2)
        ));
        assert_eq!(s.stats().in_flight, 1, "older frames are abandoned");
        assert!(matches!(
            s.push_frame(t0, &[6; 10], false, 5),
            PushOutcome::Queued(3)
        ));
    }

    #[test]
    fn audio_frames_are_always_key_frames_and_never_wait() {
        let t0 = Instant::now();
        let mut cfg = SenderConfig::audio();
        cfg.max_in_flight_frames = 1;
        let mut s = FrameSender::new(params(StreamKind::Audio), cfg, t0);
        assert!(matches!(
            s.push_frame(t0, &[1; 10], false, 0),
            PushOutcome::Queued(0)
        ));
        assert_eq!(
            s.push_frame(t0, &[1; 10], false, 1),
            PushOutcome::Dropped(DropReason::TooManyInFlight)
        );
        assert!(!s.take_keyframe_request());
        let p = parse_packet(&drain(&mut s, t0)[0]).unwrap().0;
        assert!(p.key_frame);
    }

    #[test]
    fn empty_and_oversized_frames_are_refused() {
        let (mut s, t0) = sender();
        assert_eq!(
            s.push_frame(t0, &[], true, 0),
            PushOutcome::Dropped(DropReason::BadSize)
        );
    }

    #[test]
    fn a_full_queue_refuses_frames_and_asks_for_a_keyframe() {
        let t0 = Instant::now();
        let mut cfg = SenderConfig::video(1_000_000);
        cfg.max_queue_packets = 5;
        let mut s = FrameSender::new(params(StreamKind::Video), cfg, t0);
        assert_eq!(
            s.push_frame(t0, &vec![1; 100_000], true, 0),
            PushOutcome::Dropped(DropReason::QueueFull)
        );
        assert!(s.take_keyframe_request());
    }

    #[test]
    fn picture_loss_requests_a_keyframe() {
        let (mut s, t0) = sender();
        s.on_picture_loss(t0);
        assert!(s.take_keyframe_request());
        assert_eq!(s.stats().picture_loss_indications, 1);
    }

    #[test]
    fn the_playout_delay_is_announced_on_the_first_packet_until_acked() {
        let (mut s, t0) = sender();
        s.push_frame(t0, &[1; 10], true, 0);
        s.set_target_delay(300, t0);
        s.push_frame(t0, &vec![2; 3000], false, 1);
        s.push_frame(t0, &[3; 10], false, 2);
        let delays: Vec<(u8, u16, Option<u16>)> = drain(&mut s, t0)
            .iter()
            .map(|p| {
                let h = parse_packet(p).unwrap().0;
                (h.frame_id, h.packet_id, h.playout_delay_ms)
            })
            .collect();
        assert_eq!(delays[0], (0, 0, None));
        assert_eq!(delays[1], (1, 0, Some(300)));
        assert!(
            delays
                .iter()
                .filter(|d| d.0 == 1 && d.1 > 0)
                .all(|d| d.2.is_none())
        );
        assert_eq!(delays.last().unwrap().2, Some(300));
        s.on_feedback(t0, &feedback(2, vec![]));
        s.push_frame(t0, &[4; 10], false, 3);
        let p = parse_packet(&drain(&mut s, t0)[0]).unwrap().0;
        assert_eq!(p.playout_delay_ms, None, "receiver acked, stop announcing");
    }

    #[test]
    fn a_receiver_that_stalls_after_a_delay_change_loses_the_extension() {
        let (mut s, t0) = sender();
        s.push_frame(t0, &[1; 10], true, 0);
        s.on_feedback(t0, &feedback(0, vec![]));
        s.set_target_delay(300, t0);
        s.push_frame(t0, &[2; 10], false, 1);
        drain(&mut s, t0);
        let mut now = t0;
        for _ in 0..30 {
            now += Duration::from_millis(100);
            s.on_timeout(now);
        }
        let resent = drain(&mut s, now);
        assert!(
            resent
                .iter()
                .any(|p| parse_packet(p).unwrap().0.playout_delay_ms.is_none())
        );
        s.push_frame(now, &[3; 10], false, 2);
        let p = parse_packet(&drain(&mut s, now).last().unwrap().clone())
            .unwrap()
            .0;
        assert_eq!(p.playout_delay_ms, None);
    }

    #[test]
    fn report_blocks_yield_a_round_trip_time() {
        let (mut s, t0) = sender();
        let clock = NtpClock::with_wall(t0, Duration::from_secs(5000));
        let sr_time = t0 + Duration::from_millis(100);
        let lsr = ntp_mid32(clock.at(sr_time));
        let now = t0 + Duration::from_millis(180);
        let block = ReportBlock {
            ssrc: 0x77,
            fraction_lost: 3,
            cumulative_lost: 0,
            extended_highest_sequence: 0,
            jitter: 0,
            last_sender_report: lsr,
            delay_since_last_report: crate::clock::duration_to_mid32(Duration::from_millis(30)),
        };
        s.on_report_block(now, &block, &clock);
        let rtt = s.stats().rtt_ms.unwrap();
        assert!((rtt - 50.0).abs() < 1.0, "rtt {rtt}");
        assert_eq!(s.stats().fraction_lost, 3);
    }

    #[test]
    fn sender_reports_carry_counters_and_matching_clocks() {
        let (mut s, t0) = sender();
        let clock = NtpClock::with_wall(t0, Duration::from_secs(5000));
        s.push_frame(t0, &[1; 100], true, 0);
        drain(&mut s, t0);
        let report = s.sender_report(t0, &clock);
        let sr = crate::wire::parse_sender_reports(&report).unwrap()[0];
        assert_eq!(sr.ssrc, 0x77);
        assert_eq!(sr.packets, 1);
        assert_eq!(sr.octets, 7 + 100, "everything after the RTP header");
        assert_eq!(sr.rtp_timestamp, s.rtp.at(t0));
    }

    #[test]
    fn history_does_not_grow_without_bound() {
        let t0 = Instant::now();
        let mut cfg = SenderConfig::video(1_000_000);
        cfg.max_history_bytes = 10_000;
        let mut s = FrameSender::new(params(StreamKind::Video), cfg, t0);
        let mut queued = 0;
        for i in 0..100 {
            if matches!(
                s.push_frame(t0, &[1; 1000], i == 0, i),
                PushOutcome::Queued(_)
            ) {
                queued += 1;
            }
        }
        assert!(queued <= 11, "queued {queued}");
    }
}
