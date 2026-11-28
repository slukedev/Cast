//! Length-prefixed framing.

use bytes::{Buf, BufMut, BytesMut};
use prost::Message;

use crate::message::CastMessage;

/// Largest frame the Cast protocol allows.
pub const MAX_FRAME_LEN: usize = 64 * 1024;

/// Framing failures. All of them are fatal for the connection.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum FrameError {
    /// The declared length exceeds [`MAX_FRAME_LEN`].
    #[error("frame of {0} bytes exceeds the {MAX_FRAME_LEN} byte limit")]
    TooLarge(usize),
    /// The body is not a valid `CastMessage`.
    #[error("malformed protobuf: {0}")]
    Malformed(String),
}

/// Incremental frame encoder and decoder.
#[derive(Debug, Default)]
pub struct FrameCodec;

impl FrameCodec {
    /// Appends one framed message to `dst`.
    pub fn encode(message: &CastMessage, dst: &mut BytesMut) -> Result<(), FrameError> {
        let len = message.encoded_len();
        if len > MAX_FRAME_LEN {
            return Err(FrameError::TooLarge(len));
        }
        dst.reserve(4 + len);
        dst.put_u32(u32::try_from(len).map_err(|_| FrameError::TooLarge(len))?);
        message
            .encode(dst)
            .map_err(|e| FrameError::Malformed(e.to_string()))
    }

    /// Removes one complete message from `src`, or returns `Ok(None)` if more bytes are needed.
    pub fn decode(src: &mut BytesMut) -> Result<Option<CastMessage>, FrameError> {
        let Some(prefix) = src.first_chunk::<4>() else {
            return Ok(None);
        };
        let len = u32::from_be_bytes(*prefix) as usize;
        if len > MAX_FRAME_LEN {
            return Err(FrameError::TooLarge(len));
        }
        if src.len() < 4 + len {
            src.reserve(4 + len - src.len());
            return Ok(None);
        }
        src.advance(4);
        let body = src.split_to(len);
        CastMessage::decode(body.freeze())
            .map(Some)
            .map_err(|e| FrameError::Malformed(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::namespace::HEARTBEAT;

    fn ping() -> CastMessage {
        CastMessage::json("sender-0", "receiver-0", HEARTBEAT, r#"{"type":"PING"}"#)
    }

    #[test]
    fn roundtrips_a_message() {
        let mut buf = BytesMut::new();
        FrameCodec::encode(&ping(), &mut buf).unwrap();
        assert_eq!(FrameCodec::decode(&mut buf).unwrap(), Some(ping()));
        assert!(buf.is_empty());
    }

    #[test]
    fn waits_for_partial_frames() {
        let mut full = BytesMut::new();
        FrameCodec::encode(&ping(), &mut full).unwrap();
        let mut partial = BytesMut::from(&full[..full.len() - 1]);
        assert_eq!(FrameCodec::decode(&mut partial).unwrap(), None);
        partial.extend_from_slice(&full[full.len() - 1..]);
        assert!(FrameCodec::decode(&mut partial).unwrap().is_some());
    }

    #[test]
    fn decodes_back_to_back_frames() {
        let mut buf = BytesMut::new();
        FrameCodec::encode(&ping(), &mut buf).unwrap();
        FrameCodec::encode(&ping(), &mut buf).unwrap();
        assert!(FrameCodec::decode(&mut buf).unwrap().is_some());
        assert!(FrameCodec::decode(&mut buf).unwrap().is_some());
        assert_eq!(FrameCodec::decode(&mut buf).unwrap(), None);
    }

    #[test]
    fn rejects_oversized_declared_length() {
        let mut buf = BytesMut::new();
        buf.put_u32(u32::try_from(MAX_FRAME_LEN).unwrap() + 1);
        assert_eq!(
            FrameCodec::decode(&mut buf),
            Err(FrameError::TooLarge(MAX_FRAME_LEN + 1))
        );
    }

    #[test]
    fn refuses_to_encode_an_oversized_message() {
        let big = CastMessage::json("a", "b", HEARTBEAT, "x".repeat(MAX_FRAME_LEN + 1));
        let mut buf = BytesMut::new();
        assert!(matches!(
            FrameCodec::encode(&big, &mut buf),
            Err(FrameError::TooLarge(_))
        ));
        assert!(buf.is_empty(), "nothing is written for a refused message");
    }

    #[test]
    fn accepts_a_frame_exactly_at_the_limit() {
        let mut buf = BytesMut::new();
        buf.put_u32(u32::try_from(MAX_FRAME_LEN).unwrap());
        assert_eq!(FrameCodec::decode(&mut buf), Ok(None));
    }

    #[test]
    fn rejects_garbage_body() {
        let mut buf = BytesMut::new();
        buf.put_u32(3);
        buf.extend_from_slice(&[0xff, 0xff, 0xff]);
        assert!(matches!(
            FrameCodec::decode(&mut buf),
            Err(FrameError::Malformed(_))
        ));
    }

    #[test]
    fn encodes_the_canonical_ping_bytes() {
        let mut buf = BytesMut::new();
        FrameCodec::encode(&ping(), &mut buf).unwrap();
        // protocol_version=0, then source_id tag 0x12.
        assert_eq!(&buf[4..8], &[0x08, 0x00, 0x12, 0x08]);
    }

    mod fuzz {
        use proptest::prelude::*;

        use super::*;

        proptest! {
            #[test]
            fn arbitrary_bytes_never_panic_or_grow_unbounded(
                chunks in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..2048), 0..40)
            ) {
                let mut buf = BytesMut::new();
                'outer: for chunk in chunks {
                    buf.extend_from_slice(&chunk);
                    loop {
                        match FrameCodec::decode(&mut buf) {
                            Ok(Some(_)) => {}
                            Ok(None) => break,
                            Err(_) => break 'outer,
                        }
                    }
                    prop_assert!(buf.len() <= MAX_FRAME_LEN + 4 + 2048);
                }
            }

            #[test]
            fn valid_messages_roundtrip_in_any_chunking(
                bodies in proptest::collection::vec("[ -~]{0,300}", 1..8),
                cut in 1usize..97,
            ) {
                let sent: Vec<_> = bodies
                    .iter()
                    .map(|b| CastMessage::json("sender-0", "receiver-0", HEARTBEAT, b.clone()))
                    .collect();
                let mut wire = BytesMut::new();
                for m in &sent {
                    FrameCodec::encode(m, &mut wire).unwrap();
                }
                let wire = wire.freeze();
                let mut buf = BytesMut::new();
                let mut got = Vec::new();
                for piece in wire.chunks(cut) {
                    buf.extend_from_slice(piece);
                    while let Some(m) = FrameCodec::decode(&mut buf).unwrap() {
                        got.push(m);
                    }
                }
                prop_assert_eq!(got, sent);
            }
        }
    }
}
