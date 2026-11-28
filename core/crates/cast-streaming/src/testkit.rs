//! A fake receiver for tests: reassembles, decrypts and acknowledges frames like a real Cast
//! receiver would, with loss and reorder injection on the incoming packets.
//!
//! It speaks the receiver half of the protocol: it parses Cast RTP, rebuilds frames from
//! packets, decrypts them with the key from the OFFER, delivers them in order (jumping ahead on
//! a key frame), and answers with RTCP receiver reports, checkpoint acknowledgements, NACK loss
//! fields and picture loss indications.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_panics_doc,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::match_same_arms,
    missing_docs
)]

use std::{
    collections::{BTreeMap, HashMap},
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use tokio::{
    net::UdpSocket,
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

use crate::{
    clock::{duration_to_mid32, ntp_mid32},
    crypto::FrameCipher,
    wire::{
        ALL_PACKETS_LOST, CastFeedback, LossField, PacketHeader, ReportBlock, SenderReport,
        parse_packet, parse_sender_reports, write_cast_feedback, write_picture_loss,
        write_receiver_report,
    },
};

/// What the network does to one arriving packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    Deliver,
    Drop,
    /// Deliver after this many later packets have arrived (reordering).
    Hold(usize),
}

/// Decides each packet's fate from its arrival index (counting every datagram) and header.
pub type Impairment = Box<dyn FnMut(u64, &PacketHeader) -> Fate + Send>;

/// One receiver stream.
#[derive(Clone)]
pub struct RxStreamConfig {
    pub sender_ssrc: u32,
    pub receiver_ssrc: u32,
    pub cipher: FrameCipher,
}

pub struct FakeReceiverConfig {
    pub streams: Vec<RxStreamConfig>,
    pub playout_delay_ms: u16,
    pub feedback_interval: Duration,
    /// How long a gap must persist before it is reported missing.
    pub nack_delay: Duration,
    pub impairment: Option<Impairment>,
}

impl FakeReceiverConfig {
    pub fn new(streams: Vec<RxStreamConfig>) -> Self {
        Self {
            streams,
            playout_delay_ms: 200,
            feedback_interval: Duration::from_millis(20),
            nack_delay: Duration::from_millis(15),
            impairment: None,
        }
    }
}

/// A frame as the receiver's decoder would get it.
#[derive(Debug, Clone)]
pub struct ReceivedFrame {
    pub sender_ssrc: u32,
    pub frame_id: i64,
    pub key: bool,
    pub rtp_timestamp: u32,
    pub data: Vec<u8>,
    pub arrived: Instant,
}

#[derive(Debug, Default, Clone)]
pub struct ReceiverStats {
    pub datagrams: u64,
    pub packets_accepted: u64,
    pub dropped_by_network: u64,
    pub reordered_by_network: u64,
    pub duplicates: u64,
    pub sender_reports: Vec<SenderReport>,
    pub delay_announcements: Vec<u16>,
    pub sequences: Vec<u16>,
    pub feedback_sent: u64,
    pub nack_fields_sent: u64,
}

enum Control {
    KeyframeRequest,
    Stop(oneshot::Sender<()>),
}

pub struct FakeReceiver {
    addr: SocketAddr,
    frames: mpsc::UnboundedReceiver<ReceivedFrame>,
    control: mpsc::UnboundedSender<Control>,
    stats: Arc<Mutex<ReceiverStats>>,
    task: Option<JoinHandle<()>>,
}

impl FakeReceiver {
    /// Binds to `127.0.0.1` on a free port.
    pub async fn start(config: FakeReceiverConfig) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let (frame_tx, frames) = mpsc::unbounded_channel();
        let (control, control_rx) = mpsc::unbounded_channel();
        let stats = Arc::new(Mutex::new(ReceiverStats::default()));
        let streams = config
            .streams
            .iter()
            .map(|c| (c.sender_ssrc, RxStream::new(c.clone())))
            .collect();
        let driver = State {
            socket,
            streams,
            frame_tx,
            stats: stats.clone(),
            playout_delay_ms: config.playout_delay_ms,
            feedback_interval: config.feedback_interval,
            nack_delay: config.nack_delay,
            impairment: config.impairment,
            held: Vec::new(),
            peer: None,
            arrivals: 0,
            pli: false,
        };
        let task = tokio::spawn(driver.run(control_rx));
        Self {
            addr,
            frames,
            control,
            stats,
            task: Some(task),
        }
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn stats(&self) -> ReceiverStats {
        self.stats.lock().unwrap().clone()
    }

    /// Asks the sender for a key frame with a picture loss indication.
    pub fn request_keyframe(&self) {
        let _ = self.control.send(Control::KeyframeRequest);
    }

    /// The next decodable frame, or `None` after `wait`.
    pub async fn next_frame(&mut self, wait: Duration) -> Option<ReceivedFrame> {
        tokio::time::timeout(wait, self.frames.recv())
            .await
            .ok()
            .flatten()
    }

    /// Every frame delivered so far without waiting.
    pub fn drain_frames(&mut self) -> Vec<ReceivedFrame> {
        std::iter::from_fn(|| self.frames.try_recv().ok()).collect()
    }

    pub async fn stop(mut self) {
        let (tx, rx) = oneshot::channel();
        if self.control.send(Control::Stop(tx)).is_ok() {
            let _ = rx.await;
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

struct Partial {
    parts: Vec<Option<Vec<u8>>>,
    highest_seen: u16,
    key: bool,
    rtp_timestamp: u32,
    gap_since: Option<Instant>,
}

struct RxStream {
    config: RxStreamConfig,
    latest: i64,
    checkpoint: i64,
    partial: BTreeMap<i64, Partial>,
    complete: BTreeMap<i64, ReceivedFrame>,
    unseen_since: HashMap<i64, Instant>,
    last_sr: Option<(u32, Instant)>,
    first_sequence: Option<u16>,
    highest_extended: u32,
    received: u32,
    feedback_count: u8,
}

impl RxStream {
    fn new(config: RxStreamConfig) -> Self {
        Self {
            config,
            latest: -1,
            checkpoint: -1,
            partial: BTreeMap::new(),
            complete: BTreeMap::new(),
            unseen_since: HashMap::new(),
            last_sr: None,
            first_sequence: None,
            highest_extended: 0,
            received: 0,
            feedback_count: 0,
        }
    }

    fn expand(&self, low: u8) -> i64 {
        if self.latest < 0 {
            return i64::from(low);
        }
        let delta = i64::from(low.wrapping_sub((self.latest & 0xff) as u8) as i8);
        (self.latest + delta).max(0)
    }
}

struct State {
    socket: UdpSocket,
    streams: HashMap<u32, RxStream>,
    frame_tx: mpsc::UnboundedSender<ReceivedFrame>,
    stats: Arc<Mutex<ReceiverStats>>,
    playout_delay_ms: u16,
    feedback_interval: Duration,
    nack_delay: Duration,
    impairment: Option<Impairment>,
    held: Vec<(usize, Vec<u8>)>,
    peer: Option<SocketAddr>,
    arrivals: u64,
    pli: bool,
}

impl State {
    async fn run(mut self, mut control: mpsc::UnboundedReceiver<Control>) {
        let mut buf = vec![0u8; 4096];
        let mut tick = tokio::time::interval(self.feedback_interval);
        loop {
            tokio::select! {
                r = self.socket.recv_from(&mut buf) => {
                    let Ok((n, from)) = r else { continue };
                    self.peer = Some(from);
                    self.on_datagram(buf[..n].to_vec());
                }
                _ = tick.tick() => self.send_feedback().await,
                c = control.recv() => match c {
                    Some(Control::KeyframeRequest) => self.pli = true,
                    Some(Control::Stop(done)) => {
                        let _ = done.send(());
                        return;
                    }
                    None => return,
                },
            }
        }
    }

    fn on_datagram(&mut self, datagram: Vec<u8>) {
        let now = Instant::now();
        self.stats.lock().unwrap().datagrams += 1;
        if let Ok(reports) = parse_sender_reports(&datagram)
            && !reports.is_empty()
        {
            for sr in reports {
                if let Some(s) = self.streams.get_mut(&sr.ssrc) {
                    s.last_sr = Some((ntp_mid32(sr.ntp), now));
                }
                self.stats.lock().unwrap().sender_reports.push(sr);
            }
            return;
        }
        let Ok((header, _)) = parse_packet(&datagram) else {
            return;
        };
        let index = self.arrivals;
        self.arrivals += 1;
        let fate = self
            .impairment
            .as_mut()
            .map_or(Fate::Deliver, |f| f(index, &header));
        // Held packets age with every arrival, whatever the fate of the new one.
        let mut ready = Vec::new();
        self.held.retain_mut(|(remaining, data)| {
            *remaining -= 1;
            if *remaining == 0 {
                ready.push(std::mem::take(data));
                false
            } else {
                true
            }
        });
        match fate {
            Fate::Deliver => self.accept(&datagram, now),
            Fate::Drop => self.stats.lock().unwrap().dropped_by_network += 1,
            Fate::Hold(n) if n > 0 => {
                self.stats.lock().unwrap().reordered_by_network += 1;
                self.held.push((n, datagram));
            }
            Fate::Hold(_) => self.accept(&datagram, now),
        }
        for data in ready {
            self.accept(&data, now);
        }
    }

    fn accept(&mut self, datagram: &[u8], now: Instant) {
        let Ok((h, payload)) = parse_packet(datagram) else {
            return;
        };
        let Some(stream) = self.streams.get_mut(&h.ssrc) else {
            return;
        };
        {
            let mut stats = self.stats.lock().unwrap();
            stats.packets_accepted += 1;
            stats.sequences.push(h.sequence);
            if let Some(d) = h.playout_delay_ms {
                stats.delay_announcements.push(d);
            }
        }
        stream.received += 1;
        let first = *stream.first_sequence.get_or_insert(h.sequence);
        let extended = u32::from(h.sequence.wrapping_sub(first));
        stream.highest_extended = stream.highest_extended.max(extended);

        let frame = stream.expand(h.frame_id);
        if frame <= stream.checkpoint || stream.complete.contains_key(&frame) {
            self.stats.lock().unwrap().duplicates += 1;
            return;
        }
        stream.latest = stream.latest.max(frame);
        stream.unseen_since.remove(&frame);
        let count = usize::from(h.max_packet_id) + 1;
        let partial = stream.partial.entry(frame).or_insert_with(|| Partial {
            parts: vec![None; count],
            highest_seen: 0,
            key: h.key_frame,
            rtp_timestamp: h.rtp_timestamp,
            gap_since: None,
        });
        if partial.parts.len() != count {
            return;
        }
        let slot = &mut partial.parts[usize::from(h.packet_id)];
        if slot.is_some() {
            self.stats.lock().unwrap().duplicates += 1;
            return;
        }
        *slot = Some(payload.to_vec());
        partial.highest_seen = partial.highest_seen.max(h.packet_id);
        if partial.parts.iter().all(Option::is_some) {
            let partial = stream.partial.remove(&frame).expect("present");
            let mut data: Vec<u8> = partial.parts.into_iter().flatten().flatten().collect();
            stream
                .config
                .cipher
                .apply(u32::try_from(frame).unwrap_or(0), &mut data);
            stream.complete.insert(
                frame,
                ReceivedFrame {
                    sender_ssrc: h.ssrc,
                    frame_id: frame,
                    key: partial.key,
                    rtp_timestamp: partial.rtp_timestamp,
                    data,
                    arrived: now,
                },
            );
            self.advance(h.ssrc);
        }
    }

    fn advance(&mut self, ssrc: u32) {
        let Some(s) = self.streams.get_mut(&ssrc) else {
            return;
        };
        loop {
            let next = s.checkpoint + 1;
            if let Some(f) = s.complete.remove(&next) {
                s.checkpoint = next;
                let _ = self.frame_tx.send(f);
                continue;
            }
            let jump = s
                .complete
                .iter()
                .find(|(id, f)| f.key && **id > next)
                .map(|(id, _)| *id);
            let Some(key_id) = jump else { break };
            s.complete = s.complete.split_off(&key_id);
            s.partial = s.partial.split_off(&key_id);
            s.unseen_since.retain(|id, _| *id >= key_id);
            s.checkpoint = key_id - 1;
        }
    }

    async fn send_feedback(&mut self) {
        let Some(peer) = self.peer else { return };
        let now = Instant::now();
        let mut out = Vec::new();
        let mut any = false;
        let mut nack_fields = 0;
        let streams: Vec<u32> = self.streams.keys().copied().collect();
        for ssrc in streams {
            let delay = self.playout_delay_ms;
            let nack_delay = self.nack_delay;
            let Some(s) = self.streams.get_mut(&ssrc) else {
                continue;
            };
            if s.latest < 0 && s.last_sr.is_none() {
                continue;
            }
            any = true;
            let (lsr, dlsr) = s.last_sr.map_or((0, 0), |(mid, at)| {
                (mid, duration_to_mid32(now.saturating_duration_since(at)))
            });
            let expected = if s.first_sequence.is_some() {
                s.highest_extended + 1
            } else {
                0
            };
            let lost = expected.saturating_sub(s.received);
            write_receiver_report(
                &mut out,
                s.config.receiver_ssrc,
                &[ReportBlock {
                    ssrc,
                    fraction_lost: 0,
                    cumulative_lost: lost.min(0x00ff_ffff),
                    extended_highest_sequence: s.highest_extended,
                    jitter: 0,
                    last_sender_report: lsr,
                    delay_since_last_report: dlsr,
                }],
            );
            if self.pli {
                write_picture_loss(&mut out, s.config.receiver_ssrc, ssrc);
            }
            let losses = collect_losses(s, now, nack_delay);
            nack_fields += losses.len();
            let first = s.checkpoint + 2;
            let mut bits = vec![0u8; 2];
            for id in s.complete.keys().filter(|id| **id >= first) {
                let offset = usize::try_from(*id - first).unwrap_or(0);
                if offset / 8 >= bits.len() {
                    bits.resize(offset / 8 + 1, 0);
                }
                bits[offset / 8] |= 1 << (offset % 8);
            }
            s.feedback_count = s.feedback_count.wrapping_add(1);
            write_cast_feedback(
                &mut out,
                &CastFeedback {
                    receiver_ssrc: s.config.receiver_ssrc,
                    sender_ssrc: ssrc,
                    checkpoint: if s.checkpoint < 0 {
                        0xff
                    } else {
                        (s.checkpoint & 0xff) as u8
                    },
                    playout_delay_ms: delay,
                    losses,
                    received_offsets: vec![],
                },
                &bits,
                s.feedback_count,
            );
        }
        self.pli = false;
        if any {
            let _ = self.socket.send_to(&out, peer).await;
            let mut stats = self.stats.lock().unwrap();
            stats.feedback_sent += 1;
            stats.nack_fields_sent += nack_fields as u64;
        }
    }
}

/// Builds the loss fields for everything missing between the checkpoint and the newest frame.
fn collect_losses(s: &mut RxStream, now: Instant, nack_delay: Duration) -> Vec<LossField> {
    let mut out = Vec::new();
    for frame in (s.checkpoint + 1)..=s.latest {
        if s.complete.contains_key(&frame) {
            continue;
        }
        let low = (frame & 0xff) as u8;
        match s.partial.get_mut(&frame) {
            None => {
                let since = *s.unseen_since.entry(frame).or_insert(now);
                if now.saturating_duration_since(since) >= nack_delay && frame < s.latest {
                    out.push(LossField {
                        frame_id: low,
                        packet_id: ALL_PACKETS_LOST,
                        bits: 0,
                    });
                }
            }
            Some(p) => {
                let limit = if frame == s.latest {
                    usize::from(p.highest_seen)
                } else {
                    p.parts.len()
                };
                let missing: Vec<u16> = (0..limit)
                    .filter(|i| p.parts[*i].is_none())
                    .map(|i| u16::try_from(i).unwrap_or(0))
                    .collect();
                if missing.is_empty() {
                    p.gap_since = None;
                    continue;
                }
                let since = *p.gap_since.get_or_insert(now);
                if now.saturating_duration_since(since) < nack_delay {
                    continue;
                }
                let mut i = 0;
                while i < missing.len() {
                    let first = missing[i];
                    let mut bits = 0u8;
                    i += 1;
                    while i < missing.len() && missing[i] - first <= 8 {
                        bits |= 1 << (missing[i] - first - 1);
                        i += 1;
                    }
                    out.push(LossField {
                        frame_id: low,
                        packet_id: first,
                        bits,
                    });
                }
            }
        }
        if out.len() >= 255 {
            break;
        }
    }
    out
}
