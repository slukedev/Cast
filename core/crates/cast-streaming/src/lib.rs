//! Cast Streaming (the protocol Chrome uses for tab and desktop mirroring), sender side.
//!
//! The pieces, from the wire up:
//!
//! - [`wire`]: Cast RTP packets and the RTCP packets exchanged with the receiver.
//! - [`crypto`]: per frame AES-128-CTR.
//! - [`h264`]: length prefixed to Annex B conversion.
//! - [`offer`]: the `OFFER` and `ANSWER` messages of the `webrtc` namespace.
//! - [`sender`]: the sans-io state machine of one stream (packetizing, pacing, ack and NACK
//!   repair, kickstart, playout delay).
//! - [`delay`]: adaptive playout delay.
//! - [`session`]: the async driver that owns the UDP socket.
//!
//! Negotiation over the Cast control channel is left to the caller (see `cast-session`).

pub mod clock;
pub mod crypto;
pub mod delay;
mod error;
pub mod h264;
pub mod offer;
pub mod sender;
pub mod session;
#[cfg(any(test, feature = "testkit"))]
pub mod testkit;
pub mod wire;

pub use error::Error;
pub use offer::{AudioCodec, AudioOffer, Negotiated, OfferBuilder, PendingOffer, VideoOffer};
pub use session::{
    AudioFrame, EndReason, SendStatus, StreamSetup, Streamer, StreamerConfig, StreamerStats,
    VideoFrame,
};
