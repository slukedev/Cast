//! Talks CASTV2 to one device: TLS channel, heartbeat, launch, load, volume, reconnect.

pub mod channel;
pub mod error;
pub mod mirror;
pub mod session;
pub mod state;

pub use channel::{Connection, PinPolicy};
pub use error::SessionError;
pub use mirror::{MirrorConfig, MirrorError, MirrorSession};
pub use session::{SessionConfig, SessionHandle, StreamKind, spawn};
pub use state::{Backoff, SessionState};
