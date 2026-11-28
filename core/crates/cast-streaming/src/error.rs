//! Error type for the whole crate.

/// Everything that can go wrong while negotiating or streaming.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// An access unit is not valid length prefixed H.264.
    #[error("malformed H.264 access unit: {0}")]
    Avcc(&'static str),
    /// A received datagram is not a valid Cast RTP or RTCP packet.
    #[error("malformed packet: {0}")]
    Malformed(&'static str),
    /// The receiver answered the OFFER with an error.
    #[error("the receiver rejected the offer ({code}): {description}")]
    OfferRejected {
        /// Receiver error code, 0 when absent.
        code: i64,
        /// Receiver description.
        description: String,
    },
    /// The ANSWER is well formed JSON but does not describe a usable stream.
    #[error("unusable answer: {0}")]
    InvalidAnswer(String),
    /// JSON could not be produced or parsed.
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    /// Socket failure.
    #[error("socket: {0}")]
    Io(#[from] std::io::Error),
    /// A configuration value is out of range.
    #[error("invalid configuration: {0}")]
    Config(&'static str),
    /// The session has ended.
    #[error("the streaming session has ended")]
    Closed,
}
