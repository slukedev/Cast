//! Namespace and application identifiers.

/// Virtual connection management.
pub const CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
/// Keep-alive.
pub const HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
/// Receiver control: launch, stop, volume, status.
pub const RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
/// Media control: load, play, pause, seek.
pub const MEDIA: &str = "urn:x-cast:com.google.cast.media";
/// Default Media Receiver application id.
pub const DEFAULT_MEDIA_RECEIVER: &str = "CC1AD845";
/// Sender id used for every message.
pub const SENDER_ID: &str = "sender-0";
/// Platform receiver endpoint.
pub const PLATFORM_RECEIVER: &str = "receiver-0";
/// Cast Streaming session negotiation (`OFFER` and `ANSWER`).
pub const WEBRTC: &str = "urn:x-cast:com.google.cast.webrtc";
/// Receiver application Chrome uses for tab and desktop mirroring (audio and video).
pub const MIRRORING_RECEIVER: &str = "0F5096E8";
/// Receiver application for audio only mirroring.
pub const AUDIO_MIRRORING_RECEIVER: &str = "85CDB22F";
