//! Foreign interface of the Cast core.
//!
//! Swift owns capture and hardware encoding and hands encoded samples in; Rust owns discovery,
//! the Cast session, muxing and serving. All exported types are plain records, enums, and objects
//! so the generated Swift stays idiomatic. Swift never blocks on Rust: sample pushes are
//! non-blocking and state changes arrive through listener callbacks.

mod discovery;
mod error;
mod media_url;
mod model;
mod runtime;
mod stream;

pub use discovery::CastEngine;
pub use error::CastError;
pub use model::{
    AudioParams, CastDevice, CastState, DeviceListener, EncodedSample, FailureReason,
    LatencyProfile, StateListener, VideoParams, recommended_keyframe_interval_ms,
};
pub use stream::{CastStream, StreamAudioCodec, StreamingOptions, StreamingStats, Transport};

uniffi::setup_scaffolding!();
