//! Server errors.

/// Failures starting or running the server.
#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    /// Could not bind the listening socket.
    #[error("could not bind the media server: {0}")]
    Bind(#[from] std::io::Error),
    /// The file to serve is missing or not a regular file.
    #[error("cannot serve {0}: not a readable file")]
    BadFile(String),
}
