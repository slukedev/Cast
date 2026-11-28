//! Error taxonomy.

use std::time::Duration;

/// Everything that can end or interrupt a session.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum SessionError {
    /// TCP connect failed or timed out.
    #[error("could not reach the device: {0}")]
    Unreachable(String),
    /// TLS handshake failed.
    #[error("secure connection failed: {0}")]
    Tls(String),
    /// The device presented a different certificate than the one pinned for it.
    #[error("device certificate does not match the pinned one")]
    PinMismatch,
    /// Peer sent bytes that are not valid CASTV2.
    #[error("protocol violation: {0}")]
    Protocol(String),
    /// No traffic from the device within the deadline.
    #[error("device stopped responding after {0:?}")]
    HeartbeatTimeout(Duration),
    /// The device refused to launch the receiver, for example because another sender owns it.
    #[error("device refused to start the receiver: {0}")]
    LaunchRefused(String),
    /// The device could not play the stream.
    #[error("device could not play the stream: {0}")]
    PlaybackFailed(String),
    /// The connection closed.
    #[error("connection closed")]
    Closed,
}

impl SessionError {
    /// Whether reconnecting can help.
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::Unreachable(_) | Self::HeartbeatTimeout(_) | Self::Closed | Self::Protocol(_)
        )
    }
}
