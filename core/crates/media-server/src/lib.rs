//! LAN-only HTTP server for the Cast receiver.
//!
//! Every URL starts with a per-session random token, requests from addresses other than the
//! allowed device (or private LAN ranges) get a bare 404, memory is bounded by a fixed segment
//! window plus a connection cap, and file bodies are streamed from disk, never buffered.

mod error;
mod files;
mod server;
mod store;

pub use error::ServerError;
pub use files::FileRegistry;
pub use server::{AllowList, MediaServer, ServerConfig};
pub use store::{LiveStore, StoredSegment};
