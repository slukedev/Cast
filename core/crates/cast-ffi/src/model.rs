//! Records, enums and callback traits exposed to Swift.

use cast_session::{SessionError, SessionState};

/// A discovered Cast receiver.
#[derive(Debug, Clone, uniffi::Record)]
pub struct CastDevice {
    /// Stable id.
    pub id: String,
    /// Friendly name.
    pub name: String,
    /// Model name.
    pub model: String,
    /// IPv4 address.
    pub host: String,
    /// TLS port.
    pub port: u16,
}

/// Session state for the UI.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CastState {
    /// Nothing running.
    Idle,
    /// Opening the connection; `attempt` above 0 means a reconnect.
    Connecting {
        /// Reconnect attempt.
        attempt: u32,
    },
    /// Starting the receiver app.
    Launching,
    /// Receiver loaded the stream.
    Loaded,
    /// Playing.
    Playing,
    /// Receiver is buffering.
    Buffering,
    /// Paused.
    Paused,
    /// Failed for good.
    Failed {
        /// What went wrong, for the UI to map to copy.
        reason: FailureReason,
        /// Technical detail for logs.
        detail: String,
    },
    /// Ended.
    Stopped,
}

/// Why a cast failed. Swift maps these to user-facing text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FailureReason {
    /// Device unreachable or went silent.
    Unreachable,
    /// TLS failed.
    Secure,
    /// Certificate differs from the pinned one.
    CertificateChanged,
    /// Another sender or device policy refused the launch.
    Busy,
    /// The device could not play the stream.
    Playback,
    /// Malformed traffic.
    Protocol,
}

impl From<SessionState> for CastState {
    fn from(state: SessionState) -> Self {
        match state {
            SessionState::Idle => Self::Idle,
            SessionState::Connecting { attempt } => Self::Connecting { attempt },
            SessionState::Launching => Self::Launching,
            SessionState::Loaded => Self::Loaded,
            SessionState::Playing => Self::Playing,
            SessionState::Buffering => Self::Buffering,
            SessionState::Paused => Self::Paused,
            SessionState::Stopped => Self::Stopped,
            SessionState::Error(err) => {
                let reason = match &err {
                    SessionError::Unreachable(_)
                    | SessionError::HeartbeatTimeout(_)
                    | SessionError::Closed => FailureReason::Unreachable,
                    SessionError::Tls(_) => FailureReason::Secure,
                    SessionError::PinMismatch => FailureReason::CertificateChanged,
                    SessionError::LaunchRefused(_) => FailureReason::Busy,
                    SessionError::PlaybackFailed(_) => FailureReason::Playback,
                    SessionError::Protocol(_) => FailureReason::Protocol,
                };
                Self::Failed {
                    reason,
                    detail: err.to_string(),
                }
            }
        }
    }
}

/// H.264 parameters, known after the first keyframe leaves the encoder.
#[derive(Debug, Clone, uniffi::Record)]
pub struct VideoParams {
    /// Width in pixels.
    pub width: u16,
    /// Height in pixels.
    pub height: u16,
    /// SPS NAL without start code.
    pub sps: Vec<u8>,
    /// PPS NAL without start code.
    pub pps: Vec<u8>,
}

/// AAC-LC parameters.
#[derive(Debug, Clone, uniffi::Record)]
pub struct AudioParams {
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Channels.
    pub channels: u8,
}

/// One encoded access unit from `VideoToolbox` or `AudioToolbox`.
#[derive(Debug, Clone, uniffi::Record)]
pub struct EncodedSample {
    /// `AVCC` video or raw AAC bytes.
    pub data: Vec<u8>,
    /// Presentation time in microseconds.
    pub pts_us: i64,
    /// Duration in microseconds.
    pub duration_us: u32,
    /// Sync sample flag.
    pub is_keyframe: bool,
}

/// How aggressively the live HLS path trades stability for delay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum LatencyProfile {
    /// 1 s segments, player chooses its own start point. The proven default.
    Balanced,
    /// 0.5 s segments and a playlist that asks players to start 1.5 s behind the live edge.
    /// The encoder must emit a keyframe every 0.5 s (see `recommended_keyframe_interval_ms`),
    /// otherwise segments stay as long as the keyframe interval.
    Low,
}

impl LatencyProfile {
    pub(crate) fn segment_us(self) -> i64 {
        match self {
            Self::Balanced => 1_000_000,
            Self::Low => 500_000,
        }
    }

    pub(crate) fn start_offset_us(self) -> Option<i64> {
        match self {
            Self::Balanced => None,
            Self::Low => Some(1_500_000),
        }
    }
}

/// Keyframe interval the encoder should use for `profile`, in milliseconds.
#[uniffi::export]
pub fn recommended_keyframe_interval_ms(profile: LatencyProfile) -> u32 {
    u32::try_from(profile.segment_us() / 1000).unwrap_or(1000)
}

/// Receives discovery changes.
#[uniffi::export(with_foreign)]
pub trait DeviceListener: Send + Sync {
    /// A device appeared or updated; `instance` is its mDNS instance name.
    fn device_found(&self, device: CastDevice, instance: String);
    /// A device disappeared; `instance` is the name given in `device_found`.
    fn device_lost(&self, instance: String);
}

/// Receives session changes.
#[uniffi::export(with_foreign)]
pub trait StateListener: Send + Sync {
    /// State changed.
    fn state_changed(&self, state: CastState);
    /// Certificate fingerprint of the device, to be pinned by the app.
    fn certificate_seen(&self, sha256: Vec<u8>);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_mismatch_maps_to_certificate_changed() {
        let state = CastState::from(SessionState::Error(SessionError::PinMismatch));
        assert!(matches!(
            state,
            CastState::Failed {
                reason: FailureReason::CertificateChanged,
                ..
            }
        ));
    }

    #[test]
    fn refused_launch_maps_to_busy() {
        let state = CastState::from(SessionState::Error(SessionError::LaunchRefused(
            "NOT_ALLOWED".into(),
        )));
        assert!(matches!(
            state,
            CastState::Failed {
                reason: FailureReason::Busy,
                ..
            }
        ));
    }

    #[test]
    fn profiles_map_to_keyframe_intervals() {
        assert_eq!(
            recommended_keyframe_interval_ms(LatencyProfile::Balanced),
            1000
        );
        assert_eq!(recommended_keyframe_interval_ms(LatencyProfile::Low), 500);
        assert!(LatencyProfile::Balanced.start_offset_us().is_none());
    }

    #[test]
    fn every_failure_maps_to_a_reason() {
        use SessionError as E;
        let cases = [
            (E::Unreachable(String::new()), FailureReason::Unreachable),
            (
                E::HeartbeatTimeout(std::time::Duration::ZERO),
                FailureReason::Unreachable,
            ),
            (E::Closed, FailureReason::Unreachable),
            (E::Tls(String::new()), FailureReason::Secure),
            (E::PlaybackFailed(String::new()), FailureReason::Playback),
            (E::Protocol(String::new()), FailureReason::Protocol),
        ];
        for (err, expected) in cases {
            let CastState::Failed { reason, .. } = CastState::from(SessionState::Error(err)) else {
                panic!("not failed");
            };
            assert_eq!(reason, expected);
        }
    }

    #[test]
    fn playing_passes_through() {
        assert_eq!(CastState::from(SessionState::Playing), CastState::Playing);
    }
}
