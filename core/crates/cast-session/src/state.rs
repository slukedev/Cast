//! Pure session state and reconnect policy.

use std::time::Duration;

use crate::error::SessionError;

/// Observable session state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionState {
    /// Nothing started.
    Idle,
    /// Opening the TLS channel; `attempt` is 0 for the first try.
    Connecting {
        /// Reconnect attempt number.
        attempt: u32,
    },
    /// Starting the receiver application.
    Launching,
    /// Receiver is up and media is loading.
    Loaded,
    /// Playing.
    Playing,
    /// Receiver is buffering.
    Buffering,
    /// Paused from the device or the sender.
    Paused,
    /// Ended with an error and will not retry.
    Error(SessionError),
    /// Ended on request or because playback finished.
    Stopped,
}

impl SessionState {
    /// Whether the session is finished.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Error(_) | Self::Stopped)
    }

    /// Maps a media `playerState` to a session state.
    pub fn from_player_state(player_state: &str) -> Option<Self> {
        match player_state {
            "PLAYING" => Some(Self::Playing),
            "BUFFERING" => Some(Self::Buffering),
            "PAUSED" => Some(Self::Paused),
            _ => None,
        }
    }
}

/// Exponential backoff with a cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backoff {
    /// Delay before the first retry.
    pub base: Duration,
    /// Upper bound for any delay.
    pub max: Duration,
    /// Attempts allowed before giving up.
    pub max_attempts: u32,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            base: Duration::from_secs(1),
            max: Duration::from_secs(30),
            max_attempts: 8,
        }
    }
}

impl Backoff {
    /// Delay before retry number `attempt` (1-based), or `None` when out of attempts.
    pub fn delay(&self, attempt: u32) -> Option<Duration> {
        if attempt == 0 || attempt > self.max_attempts {
            return None;
        }
        let factor = 1u32.checked_shl(attempt - 1).unwrap_or(u32::MAX);
        Some(self.base.saturating_mul(factor).min(self.max))
    }

    /// Like [`Backoff::delay`] with equal jitter: a random point in the upper half of the delay,
    /// so many clients retrying together spread out. `unit` is a sample from `0.0..1.0`.
    pub fn delay_jittered(&self, attempt: u32, unit: f64) -> Option<Duration> {
        let full = self.delay(attempt)?;
        let unit = if unit.is_finite() {
            unit.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Some(full.mul_f64(0.5 + 0.5 * unit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubles_then_caps() {
        let b = Backoff::default();
        let delays: Vec<_> = (1..=7).map(|n| b.delay(n).unwrap().as_secs()).collect();
        assert_eq!(delays, [1, 2, 4, 8, 16, 30, 30]);
    }

    #[test]
    fn gives_up_after_max_attempts() {
        assert_eq!(Backoff::default().delay(9), None);
    }

    #[test]
    fn jitter_stays_within_the_upper_half() {
        let b = Backoff::default();
        assert_eq!(b.delay_jittered(3, 0.0), Some(Duration::from_secs(2)));
        assert_eq!(b.delay_jittered(3, 1.0), Some(Duration::from_secs(4)));
        assert_eq!(b.delay_jittered(3, f64::NAN), Some(Duration::from_secs(2)));
        assert_eq!(b.delay_jittered(3, 9.0), Some(Duration::from_secs(4)));
        assert_eq!(b.delay_jittered(9, 0.5), None);
    }

    #[test]
    fn huge_attempt_counts_do_not_overflow() {
        let b = Backoff {
            base: Duration::from_secs(1),
            max: Duration::from_secs(30),
            max_attempts: u32::MAX,
        };
        assert_eq!(b.delay(u32::MAX), Some(Duration::from_secs(30)));
    }

    #[test]
    fn maps_player_states() {
        assert_eq!(
            SessionState::from_player_state("BUFFERING"),
            Some(SessionState::Buffering)
        );
        assert_eq!(SessionState::from_player_state("IDLE"), None);
    }

    #[test]
    fn only_error_and_stopped_are_terminal() {
        assert!(SessionState::Stopped.is_terminal());
        assert!(!SessionState::Playing.is_terminal());
    }
}
