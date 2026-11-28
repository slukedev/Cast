//! Errors visible to Swift.

/// Failures the app can act on.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum CastError {
    /// mDNS could not start, usually because Local Network access is off.
    #[error("discovery failed: {message}")]
    Discovery {
        /// Detail for logs.
        message: String,
    },
    /// The local media server could not start.
    #[error("media server failed: {message}")]
    Server {
        /// Detail for logs.
        message: String,
    },
    /// The parameters or samples cannot be muxed.
    #[error("invalid media: {message}")]
    Media {
        /// Detail for logs.
        message: String,
    },
    /// The device address is not a usable IPv4 address.
    #[error("invalid device address: {address}")]
    BadAddress {
        /// Offending value.
        address: String,
    },
    /// Sample pushed to a stream that is not live.
    #[error("this stream does not accept samples")]
    NotLive,
    /// The saved certificate fingerprint is not a SHA-256 digest. Ignoring it would silently
    /// downgrade to trust on first use, so the cast is refused instead.
    #[error("the saved certificate fingerprint is malformed")]
    BadPin,
    /// The URL is not an absolute `http` or `https` URL the device can fetch.
    #[error("invalid media URL: {message}")]
    BadUrl {
        /// What is wrong with it.
        message: String,
    },
}
