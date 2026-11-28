//! Property tests: parsers survive arbitrary bytes and encoders round trip.

#![allow(clippy::unwrap_used, clippy::indexing_slicing, missing_docs)]

use cast_streaming::{
    crypto::FrameCipher,
    h264::{AnnexBConverter, split_annex_b},
    wire::{
        CastFeedback, LossField, PacketHeader, parse_packet, parse_receiver_rtcp,
        parse_sender_reports, write_cast_feedback,
    },
};
use proptest::prelude::*;

proptest! {
    #[test]
    fn parsers_never_panic_on_arbitrary_bytes(data in proptest::collection::vec(any::<u8>(), 0..300)) {
        let _ = parse_packet(&data);
        let _ = parse_receiver_rtcp(&data);
        let _ = parse_sender_reports(&data);
    }

    #[test]
    fn a_packet_header_survives_a_round_trip(
        pt in 0u8..128, marker: bool, seq: u16, ts: u32, ssrc: u32, key: bool, frame: u8,
        max in 0u16..2000, delay in proptest::option::of(any::<u16>()), reference in proptest::option::of(any::<u8>()),
        payload in proptest::collection::vec(any::<u8>(), 0..64),
    ) {
        let packet_id = max / 2;
        let header = PacketHeader {
            payload_type: pt, marker, sequence: seq, rtp_timestamp: ts, ssrc, key_frame: key, frame_id: frame,
            packet_id, max_packet_id: max, reference_frame_id: reference, playout_delay_ms: delay,
        };
        let mut wire = Vec::new();
        header.write(&mut wire);
        wire.extend_from_slice(&payload);
        let (parsed, rest) = parse_packet(&wire).unwrap();
        prop_assert_eq!(parsed, header);
        prop_assert_eq!(rest, &payload[..]);
    }

    #[test]
    fn cast_feedback_survives_a_round_trip(
        checkpoint: u8, delay: u16,
        losses in proptest::collection::vec((any::<u8>(), any::<u16>(), any::<u8>()), 0..40),
        acks in proptest::collection::vec(any::<u8>(), 0..12),
    ) {
        let losses: Vec<LossField> = losses.into_iter().map(|(frame_id, packet_id, bits)| LossField { frame_id, packet_id, bits }).collect();
        let mut expected_offsets = Vec::new();
        for (k, octet) in acks.iter().enumerate() {
            for n in 0..8u16 {
                if octet >> n & 1 == 1 {
                    expected_offsets.push(u16::try_from(k).unwrap() * 8 + n);
                }
            }
        }
        let fb = CastFeedback {
            receiver_ssrc: 1, sender_ssrc: 2, checkpoint, playout_delay_ms: delay, losses, received_offsets: expected_offsets,
        };
        let mut wire = Vec::new();
        write_cast_feedback(&mut wire, &fb, &acks, 0);
        let parsed = parse_receiver_rtcp(&wire).unwrap();
        prop_assert_eq!(parsed.feedback, vec![fb]);
    }

    #[test]
    fn encryption_round_trips_for_any_frame_id_and_length(
        key: [u8; 16], mask: [u8; 16], frame: u32, data in proptest::collection::vec(any::<u8>(), 0..3000),
    ) {
        let cipher = FrameCipher::new(key, mask);
        let mut buf = data.clone();
        cipher.apply(frame, &mut buf);
        cipher.apply(frame, &mut buf);
        prop_assert_eq!(buf, data);
    }

    #[test]
    fn avcc_conversion_preserves_every_nal_unit(
        nals in proptest::collection::vec(proptest::collection::vec(1u8..=255, 1..80), 1..6),
    ) {
        let converter = AnnexBConverter::new(&[0x67, 1], &[0x68, 2], 4).unwrap();
        let mut avcc = Vec::new();
        for nal in &nals {
            avcc.extend_from_slice(&u32::try_from(nal.len()).unwrap().to_be_bytes());
            avcc.extend_from_slice(nal);
        }
        let annex_b = converter.convert(&avcc, false).unwrap();
        let split = split_annex_b(&annex_b);
        let adds_parameter_sets = nals.iter().any(|n| matches!(n[0] & 0x1f, 5 | 7));
        prop_assume!(!adds_parameter_sets);
        prop_assert_eq!(split.len(), nals.len());
        for (a, b) in split.iter().zip(&nals) {
            prop_assert_eq!(*a, &b[..]);
        }
    }
}
