//! Wire formats: Cast RTP packets and the RTCP packets exchanged with the receiver.
//!
//! A Cast RTP packet is a plain 12 byte RTP header followed by a 7 byte Cast header and the
//! frame bytes of one packet:
//!
//! ```text
//! 0  1  2  3  4  5  6  7  8  9 10 11 | 12   13        14 15     16 17          18
//! V=2 M|PT  sequence  RTP timestamp  SSRC | flags  frame id  packet id  max packet id  ref frame id
//! ```
//!
//! `flags` carries the key frame bit (0x80), the has-reference bit (0x40) and the number of
//! extensions (low 6 bits). Extensions follow the Cast header; each is a 16 bit word of
//! `type << 10 | size` and `size` bytes. Type 1 is the adaptive playout delay (size 2, ms).
//! Frame ids are 8 bit on the wire. The full 32 bit id only appears in the encryption IV.

use crate::Error;
use crate::clock::ntp_mid32;

/// Fixed RTP header length.
pub const RTP_HEADER_LEN: usize = 12;
/// Cast header length including the reference frame id.
pub const CAST_HEADER_LEN: usize = 7;
/// Length of one adaptive playout delay extension including its 16 bit header.
pub const DELAY_EXTENSION_LEN: usize = 4;
/// Largest header any packet carries; payload sizes are computed with this so every packet of a
/// frame, retransmissions included, slices the frame at the same offsets.
pub const MAX_HEADER_LEN: usize = RTP_HEADER_LEN + CAST_HEADER_LEN + DELAY_EXTENSION_LEN;
/// Loss field packet id meaning "every packet of this frame".
pub const ALL_PACKETS_LOST: u16 = 0xffff;
/// Most packets one frame may be split into.
pub const MAX_PACKETS_PER_FRAME: usize = 0xfffe;

const FLAG_KEY: u8 = 0x80;
const FLAG_HAS_REFERENCE: u8 = 0x40;
const FLAG_EXTENSIONS: u8 = 0x3f;
const EXT_ADAPTIVE_DELAY: u16 = 1;

const RTCP_SR: u8 = 200;
const RTCP_RR: u8 = 201;
const RTCP_PSFB: u8 = 206;
const FMT_PLI: u8 = 1;
const FMT_FEEDBACK: u8 = 15;
const CAST_ID: [u8; 4] = *b"CAST";
const CST2_ID: [u8; 4] = *b"CST2";

/// Header of one Cast RTP packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacketHeader {
    /// RTP payload type, 7 bits.
    pub payload_type: u8,
    /// Set on the last packet of a frame.
    pub marker: bool,
    /// RTP sequence number (new for every transmission, retransmissions included).
    pub sequence: u16,
    /// RTP timestamp of the frame.
    pub rtp_timestamp: u32,
    /// Sender SSRC.
    pub ssrc: u32,
    /// Frame is independently decodable.
    pub key_frame: bool,
    /// Low 8 bits of the frame id.
    pub frame_id: u8,
    /// Index of this packet within the frame.
    pub packet_id: u16,
    /// Index of the last packet of the frame.
    pub max_packet_id: u16,
    /// Low 8 bits of the frame this one depends on.
    pub reference_frame_id: Option<u8>,
    /// New receiver playout delay in milliseconds, announced on a frame's first packet.
    pub playout_delay_ms: Option<u16>,
}

impl PacketHeader {
    /// Bytes this header occupies on the wire.
    pub fn encoded_len(&self) -> usize {
        RTP_HEADER_LEN
            + 6
            + usize::from(self.reference_frame_id.is_some())
            + if self.playout_delay_ms.is_some() {
                DELAY_EXTENSION_LEN
            } else {
                0
            }
    }

    /// Appends the header to `out`.
    pub fn write(&self, out: &mut Vec<u8>) {
        out.push(0x80);
        out.push(u8::from(self.marker) << 7 | (self.payload_type & 0x7f));
        out.extend_from_slice(&self.sequence.to_be_bytes());
        out.extend_from_slice(&self.rtp_timestamp.to_be_bytes());
        out.extend_from_slice(&self.ssrc.to_be_bytes());
        let mut flags = u8::from(self.key_frame) * FLAG_KEY;
        if self.reference_frame_id.is_some() {
            flags |= FLAG_HAS_REFERENCE;
        }
        if self.playout_delay_ms.is_some() {
            flags |= 1;
        }
        out.push(flags);
        out.push(self.frame_id);
        out.extend_from_slice(&self.packet_id.to_be_bytes());
        out.extend_from_slice(&self.max_packet_id.to_be_bytes());
        if let Some(reference) = self.reference_frame_id {
            out.push(reference);
        }
        if let Some(delay) = self.playout_delay_ms {
            out.extend_from_slice(&((EXT_ADAPTIVE_DELAY << 10) | 2).to_be_bytes());
            out.extend_from_slice(&delay.to_be_bytes());
        }
    }
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(n)?;
        self.0 = tail;
        Some(head)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes(self.take(2)?.try_into().ok()?))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }
}

/// Parses a Cast RTP packet into its header and payload.
pub fn parse_packet(buf: &[u8]) -> Result<(PacketHeader, &[u8]), Error> {
    const BAD: Error = Error::Malformed("rtp packet");
    let mut c = Cursor(buf);
    if c.u8().ok_or(BAD)? != 0x80 {
        return Err(BAD);
    }
    let marker_and_type = c.u8().ok_or(BAD)?;
    let sequence = c.u16().ok_or(BAD)?;
    let rtp_timestamp = c.u32().ok_or(BAD)?;
    let ssrc = c.u32().ok_or(BAD)?;
    let flags = c.u8().ok_or(BAD)?;
    let frame_id = c.u8().ok_or(BAD)?;
    let packet_id = c.u16().ok_or(BAD)?;
    let max_packet_id = c.u16().ok_or(BAD)?;
    if packet_id > max_packet_id || usize::from(max_packet_id) >= MAX_PACKETS_PER_FRAME {
        return Err(BAD);
    }
    let reference_frame_id = if flags & FLAG_HAS_REFERENCE != 0 {
        Some(c.u8().ok_or(BAD)?)
    } else {
        None
    };
    let mut playout_delay_ms = None;
    for _ in 0..flags & FLAG_EXTENSIONS {
        let word = c.u16().ok_or(BAD)?;
        let body = c.take(usize::from(word & 0x3ff)).ok_or(BAD)?;
        if word >> 10 == EXT_ADAPTIVE_DELAY
            && let Ok(delay) = <[u8; 2]>::try_from(body)
        {
            playout_delay_ms = Some(u16::from_be_bytes(delay));
        }
    }
    let header = PacketHeader {
        payload_type: marker_and_type & 0x7f,
        marker: marker_and_type & 0x80 != 0,
        sequence,
        rtp_timestamp,
        ssrc,
        key_frame: flags & FLAG_KEY != 0,
        frame_id,
        packet_id,
        max_packet_id,
        reference_frame_id,
        playout_delay_ms,
    };
    Ok((header, c.0))
}

fn rtcp_header(out: &mut Vec<u8>, count_or_fmt: u8, packet_type: u8, payload_len: usize) {
    debug_assert_eq!(payload_len % 4, 0);
    let words = u16::try_from(payload_len / 4).unwrap_or(u16::MAX);
    out.push(0x80 | (count_or_fmt & 0x1f));
    out.push(packet_type);
    out.extend_from_slice(&words.to_be_bytes());
}

/// Appends an RTCP sender report (no report blocks).
pub fn write_sender_report(
    out: &mut Vec<u8>,
    ssrc: u32,
    ntp: u64,
    rtp_timestamp: u32,
    packets: u32,
    octets: u32,
) {
    rtcp_header(out, 0, RTCP_SR, 24);
    out.extend_from_slice(&ssrc.to_be_bytes());
    out.extend_from_slice(&ntp.to_be_bytes());
    out.extend_from_slice(&rtp_timestamp.to_be_bytes());
    out.extend_from_slice(&packets.to_be_bytes());
    out.extend_from_slice(&octets.to_be_bytes());
}

/// Parsed RTCP sender report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SenderReport {
    /// Sender SSRC.
    pub ssrc: u32,
    /// NTP timestamp of the report.
    pub ntp: u64,
    /// RTP timestamp matching `ntp`.
    pub rtp_timestamp: u32,
    /// Packets sent so far.
    pub packets: u32,
    /// Payload octets sent so far.
    pub octets: u32,
}

impl SenderReport {
    /// The id a receiver echoes back as `last SR` in its report block.
    pub fn status_id(&self) -> u32 {
        ntp_mid32(self.ntp)
    }
}

/// RTCP report block (one per source).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReportBlock {
    /// Source the block describes.
    pub ssrc: u32,
    /// Fraction of packets lost since the last report, in 1/256.
    pub fraction_lost: u8,
    /// Cumulative packets lost (24 bit).
    pub cumulative_lost: u32,
    /// Extended highest sequence number received.
    pub extended_highest_sequence: u32,
    /// Interarrival jitter in RTP ticks.
    pub jitter: u32,
    /// Middle 32 bits of the NTP time of the last sender report received.
    pub last_sender_report: u32,
    /// Delay since that report, in 1/65536 s.
    pub delay_since_last_report: u32,
}

impl ReportBlock {
    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.ssrc.to_be_bytes());
        out.push(self.fraction_lost);
        out.extend_from_slice(&self.cumulative_lost.to_be_bytes()[1..]);
        out.extend_from_slice(&self.extended_highest_sequence.to_be_bytes());
        out.extend_from_slice(&self.jitter.to_be_bytes());
        out.extend_from_slice(&self.last_sender_report.to_be_bytes());
        out.extend_from_slice(&self.delay_since_last_report.to_be_bytes());
    }

    fn parse(b: &[u8]) -> Option<Self> {
        let mut c = Cursor(b);
        let ssrc = c.u32()?;
        let fraction_lost = c.u8()?;
        let cumulative_lost = u32::from_be_bytes([0, c.u8()?, c.u8()?, c.u8()?]);
        Some(Self {
            ssrc,
            fraction_lost,
            cumulative_lost,
            extended_highest_sequence: c.u32()?,
            jitter: c.u32()?,
            last_sender_report: c.u32()?,
            delay_since_last_report: c.u32()?,
        })
    }
}

/// Appends a receiver report with up to 31 blocks.
pub fn write_receiver_report(out: &mut Vec<u8>, reporter_ssrc: u32, blocks: &[ReportBlock]) {
    let blocks = blocks.get(..31).unwrap_or(blocks);
    rtcp_header(
        out,
        u8::try_from(blocks.len()).unwrap_or(0),
        RTCP_RR,
        4 + 24 * blocks.len(),
    );
    out.extend_from_slice(&reporter_ssrc.to_be_bytes());
    for b in blocks {
        b.write(out);
    }
}

/// One loss field of a Cast feedback packet: a missing packet plus a bit mask of the eight
/// packets after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LossField {
    /// Low 8 bits of the frame id.
    pub frame_id: u8,
    /// First missing packet, or [`ALL_PACKETS_LOST`].
    pub packet_id: u16,
    /// Bit `n` set means packet `packet_id + 1 + n` is missing too.
    pub bits: u8,
}

/// Parsed Cast feedback (PSFB, FMT 15, "CAST").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CastFeedback {
    /// SSRC of the receiver stream sending the feedback.
    pub receiver_ssrc: u32,
    /// SSRC of the stream it concerns.
    pub sender_ssrc: u32,
    /// Low 8 bits of the highest frame such that it and every earlier frame arrived.
    pub checkpoint: u8,
    /// Playout delay the receiver currently applies, milliseconds.
    pub playout_delay_ms: u16,
    /// Missing packets, frame ids relative to the checkpoint.
    pub losses: Vec<LossField>,
    /// Frames after the checkpoint that arrived completely, as `frame - (checkpoint + 2)`.
    pub received_offsets: Vec<u16>,
}

/// Appends a Cast feedback packet. `ack_bits` is the `CST2` frame bit vector (bit `n` of octet
/// `k` is frame `checkpoint + 2 + 8k + n`); pass an empty slice to omit the extension.
pub fn write_cast_feedback(
    out: &mut Vec<u8>,
    fb: &CastFeedback,
    ack_bits: &[u8],
    feedback_count: u8,
) {
    let losses = fb.losses.get(..255).unwrap_or(&fb.losses);
    // Two octets minimum, then growing by four so the packet stays word aligned.
    let ack_len = if ack_bits.is_empty() {
        0
    } else {
        8 + ack_bits.len().saturating_sub(2).div_ceil(4) * 4
    };
    rtcp_header(
        out,
        FMT_FEEDBACK,
        RTCP_PSFB,
        16 + 4 * losses.len() + ack_len,
    );
    out.extend_from_slice(&fb.receiver_ssrc.to_be_bytes());
    out.extend_from_slice(&fb.sender_ssrc.to_be_bytes());
    out.extend_from_slice(&CAST_ID);
    out.push(fb.checkpoint);
    out.push(u8::try_from(losses.len()).unwrap_or(255));
    out.extend_from_slice(&fb.playout_delay_ms.to_be_bytes());
    for l in losses {
        out.push(l.frame_id);
        out.extend_from_slice(&l.packet_id.to_be_bytes());
        out.push(l.bits);
    }
    if ack_len > 0 {
        let padded = ack_len - 6;
        out.extend_from_slice(&CST2_ID);
        out.push(feedback_count);
        out.push(u8::try_from(padded).unwrap_or(254));
        out.extend_from_slice(ack_bits);
        out.resize(out.len() + padded - ack_bits.len(), 0);
    }
}

/// Appends a picture loss indication.
pub fn write_picture_loss(out: &mut Vec<u8>, receiver_ssrc: u32, sender_ssrc: u32) {
    rtcp_header(out, FMT_PLI, RTCP_PSFB, 8);
    out.extend_from_slice(&receiver_ssrc.to_be_bytes());
    out.extend_from_slice(&sender_ssrc.to_be_bytes());
}

/// What a receiver told us in one datagram.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReceiverRtcp {
    /// Receiver report blocks, with the reporting SSRC.
    pub report_blocks: Vec<(u32, ReportBlock)>,
    /// Cast feedback packets.
    pub feedback: Vec<CastFeedback>,
    /// Picture loss indications as (receiver ssrc, sender ssrc).
    pub picture_loss: Vec<(u32, u32)>,
}

struct RawRtcp<'a> {
    count_or_fmt: u8,
    packet_type: u8,
    payload: &'a [u8],
}

fn split_rtcp(buf: &[u8]) -> Result<Vec<RawRtcp<'_>>, Error> {
    const BAD: Error = Error::Malformed("rtcp packet");
    let mut c = Cursor(buf);
    let mut out = Vec::new();
    while !c.0.is_empty() {
        let first = c.u8().ok_or(BAD)?;
        let packet_type = c.u8().ok_or(BAD)?;
        let words = c.u16().ok_or(BAD)?;
        if first >> 6 != 2 {
            return Err(BAD);
        }
        out.push(RawRtcp {
            count_or_fmt: first & 0x1f,
            packet_type,
            payload: c.take(usize::from(words) * 4).ok_or(BAD)?,
        });
    }
    Ok(out)
}

/// Parses sender reports out of a compound packet, ignoring everything else.
pub fn parse_sender_reports(buf: &[u8]) -> Result<Vec<SenderReport>, Error> {
    const BAD: Error = Error::Malformed("sender report");
    let mut out = Vec::new();
    for p in split_rtcp(buf)? {
        if p.packet_type == RTCP_SR && p.payload.len() >= 24 {
            let mut c = Cursor(p.payload);
            let ssrc = c.u32().ok_or(BAD)?;
            let ntp_high = c.u32().ok_or(BAD)?;
            let ntp_low = c.u32().ok_or(BAD)?;
            out.push(SenderReport {
                ssrc,
                ntp: u64::from(ntp_high) << 32 | u64::from(ntp_low),
                rtp_timestamp: c.u32().ok_or(BAD)?,
                packets: c.u32().ok_or(BAD)?,
                octets: c.u32().ok_or(BAD)?,
            });
        }
    }
    Ok(out)
}

/// Parses a compound RTCP datagram from a receiver. Unknown packet types are skipped; a
/// truncated or inconsistent packet fails the whole datagram.
pub fn parse_receiver_rtcp(buf: &[u8]) -> Result<ReceiverRtcp, Error> {
    const BAD: Error = Error::Malformed("rtcp feedback");
    let mut out = ReceiverRtcp::default();
    for p in split_rtcp(buf)? {
        let mut c = Cursor(p.payload);
        match (p.packet_type, p.count_or_fmt) {
            (RTCP_RR, count) => {
                let reporter = c.u32().ok_or(BAD)?;
                for _ in 0..count {
                    let block = ReportBlock::parse(c.take(24).ok_or(BAD)?).ok_or(BAD)?;
                    out.report_blocks.push((reporter, block));
                }
            }
            (RTCP_PSFB, FMT_PLI) => {
                let receiver = c.u32().ok_or(BAD)?;
                out.picture_loss.push((receiver, c.u32().ok_or(BAD)?));
            }
            (RTCP_PSFB, FMT_FEEDBACK) => out.feedback.push(parse_feedback(c)?),
            _ => {}
        }
    }
    Ok(out)
}

fn parse_feedback(mut c: Cursor<'_>) -> Result<CastFeedback, Error> {
    const BAD: Error = Error::Malformed("cast feedback");
    let receiver_ssrc = c.u32().ok_or(BAD)?;
    let sender_ssrc = c.u32().ok_or(BAD)?;
    if c.take(4).ok_or(BAD)? != CAST_ID {
        return Err(BAD);
    }
    let checkpoint = c.u8().ok_or(BAD)?;
    let loss_count = c.u8().ok_or(BAD)?;
    let playout_delay_ms = c.u16().ok_or(BAD)?;
    let mut losses = Vec::with_capacity(usize::from(loss_count));
    for _ in 0..loss_count {
        losses.push(LossField {
            frame_id: c.u8().ok_or(BAD)?,
            packet_id: c.u16().ok_or(BAD)?,
            bits: c.u8().ok_or(BAD)?,
        });
    }
    let mut received_offsets = Vec::new();
    if c.0.get(..4) == Some(&CST2_ID[..]) {
        let _ = c.take(5);
        let octets = usize::from(c.u8().ok_or(BAD)?);
        let bits = c.take(octets).ok_or(BAD)?;
        for (k, octet) in bits.iter().enumerate() {
            for n in 0..8u16 {
                if octet >> n & 1 == 1 {
                    received_offsets.push(u16::try_from(k).unwrap_or(0) * 8 + n);
                }
            }
        }
    }
    Ok(CastFeedback {
        receiver_ssrc,
        sender_ssrc,
        checkpoint,
        playout_delay_ms,
        losses,
        received_offsets,
    })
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

    fn header() -> PacketHeader {
        PacketHeader {
            payload_type: 96,
            marker: true,
            sequence: 0xabcd,
            rtp_timestamp: 0x0102_0304,
            ssrc: 0x1122_3344,
            key_frame: true,
            frame_id: 9,
            packet_id: 2,
            max_packet_id: 5,
            reference_frame_id: Some(9),
            playout_delay_ms: Some(250),
        }
    }

    #[test]
    fn packet_layout_matches_the_documented_bytes() {
        let mut out = Vec::new();
        header().write(&mut out);
        out.extend_from_slice(&[0xee, 0xff]);
        assert_eq!(
            out,
            [
                0x80, 0xe0, 0xab, 0xcd, 1, 2, 3, 4, 0x11, 0x22, 0x33, 0x44, 0xc1, 9, 0, 2, 0, 5, 9,
                0x04, 0x02, 0, 250, 0xee, 0xff
            ]
        );
    }

    #[test]
    fn packets_round_trip() {
        let mut out = Vec::new();
        let h = header();
        h.write(&mut out);
        assert_eq!(out.len(), h.encoded_len());
        out.extend_from_slice(b"payload");
        let (parsed, payload) = parse_packet(&out).unwrap();
        assert_eq!(parsed, h);
        assert_eq!(payload, b"payload");
    }

    #[test]
    fn unknown_extensions_are_skipped_and_the_delay_still_found() {
        let mut out = Vec::new();
        PacketHeader {
            playout_delay_ms: None,
            ..header()
        }
        .write(&mut out);
        out[12] |= 2;
        out.extend_from_slice(&[(7 << 2) as u8, 3, 1, 2, 3]);
        out.extend_from_slice(&[0x04, 0x02, 0, 100]);
        out.push(0x55);
        let (h, payload) = parse_packet(&out).unwrap();
        assert_eq!(h.playout_delay_ms, Some(100));
        assert_eq!(payload, [0x55]);
    }

    #[test]
    fn broken_packets_are_rejected_not_panicked_on() {
        assert!(parse_packet(&[]).is_err());
        assert!(parse_packet(&[0x80; 17]).is_err());
        let mut out = Vec::new();
        header().write(&mut out);
        for cut in 0..out.len() {
            let _ = parse_packet(&out[..cut]);
        }
        out[15] = 9;
        assert!(parse_packet(&out).is_err(), "packet id beyond max");
        out[0] = 0x00;
        assert!(parse_packet(&out).is_err(), "wrong version");
    }

    #[test]
    fn sender_report_round_trips() {
        let mut out = Vec::new();
        write_sender_report(&mut out, 7, 0x1122_3344_5566_7788, 99, 5, 6000);
        assert_eq!(out.len(), 28);
        assert_eq!(out[..4], [0x80, 200, 0, 6]);
        let sr = parse_sender_reports(&out).unwrap()[0];
        assert_eq!(sr.ssrc, 7);
        assert_eq!(sr.ntp, 0x1122_3344_5566_7788);
        assert_eq!(sr.status_id(), 0x3344_5566);
        assert_eq!((sr.rtp_timestamp, sr.packets, sr.octets), (99, 5, 6000));
    }

    #[test]
    fn a_receiver_compound_packet_parses_completely() {
        let block = ReportBlock {
            ssrc: 1,
            fraction_lost: 12,
            cumulative_lost: 0x01_0203,
            extended_highest_sequence: 77,
            jitter: 3,
            last_sender_report: 0xdead_beef,
            delay_since_last_report: 65_536,
        };
        let fb = CastFeedback {
            receiver_ssrc: 50,
            sender_ssrc: 1,
            checkpoint: 0xff,
            playout_delay_ms: 200,
            losses: vec![
                LossField {
                    frame_id: 3,
                    packet_id: ALL_PACKETS_LOST,
                    bits: 0,
                },
                LossField {
                    frame_id: 4,
                    packet_id: 2,
                    bits: 0b101,
                },
            ],
            received_offsets: vec![0, 9],
        };
        let mut out = Vec::new();
        write_receiver_report(&mut out, 50, &[block]);
        write_picture_loss(&mut out, 50, 1);
        write_cast_feedback(&mut out, &fb, &[0b0000_0001, 0b0000_0010], 3);
        let parsed = parse_receiver_rtcp(&out).unwrap();
        assert_eq!(parsed.report_blocks, [(50, block)]);
        assert_eq!(parsed.picture_loss, [(50, 1)]);
        assert_eq!(parsed.feedback, [fb]);
    }

    #[test]
    fn feedback_without_the_ack_extension_has_no_received_frames() {
        let fb = CastFeedback {
            receiver_ssrc: 2,
            sender_ssrc: 1,
            checkpoint: 4,
            playout_delay_ms: 100,
            losses: vec![],
            received_offsets: vec![],
        };
        let mut out = Vec::new();
        write_cast_feedback(&mut out, &fb, &[], 0);
        assert_eq!(out.len(), 20);
        assert_eq!(parse_receiver_rtcp(&out).unwrap().feedback, [fb]);
    }

    #[test]
    fn truncated_or_foreign_rtcp_is_an_error() {
        let mut out = Vec::new();
        write_picture_loss(&mut out, 1, 2);
        assert!(parse_receiver_rtcp(&out[..out.len() - 1]).is_err());
        assert!(parse_receiver_rtcp(&[0x00, 0x00, 0x00, 0x00]).is_err());
        let mut fb = Vec::new();
        write_cast_feedback(
            &mut fb,
            &CastFeedback {
                receiver_ssrc: 1,
                sender_ssrc: 2,
                checkpoint: 0,
                playout_delay_ms: 1,
                losses: vec![],
                received_offsets: vec![],
            },
            &[],
            0,
        );
        fb[12] = b'X';
        assert!(parse_receiver_rtcp(&fb).is_err());
    }

    #[test]
    fn unknown_rtcp_types_are_skipped() {
        let mut out = vec![0x81, 202, 0, 1, 0, 0, 0, 1];
        write_picture_loss(&mut out, 5, 6);
        assert_eq!(parse_receiver_rtcp(&out).unwrap().picture_loss, [(5, 6)]);
    }
}
