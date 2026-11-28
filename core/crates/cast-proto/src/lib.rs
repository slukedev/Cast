//! CASTV2 wire format.
//!
//! A [`CastMessage`] is a protobuf message sent behind a 4 byte big endian length prefix. The
//! codec in [`frame`] enforces the 64 KiB limit the protocol defines so a hostile peer cannot make
//! the receiver buffer unbounded data.

pub mod frame;
pub mod message;
pub mod namespace;
pub mod payload;

pub use frame::{FrameCodec, FrameError, MAX_FRAME_LEN};
pub use message::{CastMessage, PayloadType, ProtocolVersion};
