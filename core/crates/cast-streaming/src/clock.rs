//! Time bases: NTP for sender reports and the RTP media clock.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Seconds between 1900-01-01 (NTP epoch) and 1970-01-01.
const NTP_UNIX_OFFSET: u64 = 2_208_988_800;

/// Maps monotonic instants to 64 bit NTP timestamps (32.32 fixed point seconds since 1900).
#[derive(Debug, Clone, Copy)]
pub struct NtpClock {
    anchor: Instant,
    ntp_at_anchor: u64,
}

impl NtpClock {
    /// Anchors the clock at `now`, reading the wall clock once.
    pub fn new(now: Instant) -> Self {
        let wall = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::ZERO);
        Self::with_wall(now, wall)
    }

    /// Anchors the clock at `now` with an explicit time since the Unix epoch.
    pub fn with_wall(now: Instant, since_unix_epoch: Duration) -> Self {
        let secs = since_unix_epoch.as_secs() + NTP_UNIX_OFFSET;
        let frac = (u64::from(since_unix_epoch.subsec_nanos()) << 32) / 1_000_000_000;
        Self {
            anchor: now,
            ntp_at_anchor: (secs << 32) | frac,
        }
    }

    /// NTP timestamp of `t`.
    pub fn at(&self, t: Instant) -> u64 {
        let delta = t.saturating_duration_since(self.anchor);
        let ticks = (u128::from(delta.as_secs()) << 32)
            + ((u128::from(delta.subsec_nanos()) << 32) / 1_000_000_000);
        self.ntp_at_anchor
            .wrapping_add(u64::try_from(ticks).unwrap_or(u64::MAX))
    }
}

/// Middle 32 bits of an NTP timestamp, the "last SR" id used in report blocks.
pub fn ntp_mid32(ntp: u64) -> u32 {
    u32::try_from((ntp >> 16) & 0xffff_ffff).unwrap_or(0)
}

/// Converts a middle-32 delta (units of 1/65536 s) to a duration.
pub fn mid32_to_duration(units: u32) -> Duration {
    Duration::from_micros(u64::from(units) * 1_000_000 / 65_536)
}

/// Converts a duration to middle-32 units, saturating.
pub fn duration_to_mid32(d: Duration) -> u32 {
    u32::try_from(d.as_micros().saturating_mul(65_536) / 1_000_000).unwrap_or(u32::MAX)
}

/// RTP media clock: maps capture timestamps to RTP timestamps and the current instant to the
/// RTP time sender reports advertise. The capture clock and the monotonic clock are assumed to
/// run at the same rate; if they disagree by more than [`RtpClock::MAX_SKEW`] the mapping is
/// re-anchored without moving the RTP timeline backwards.
#[derive(Debug, Clone)]
pub struct RtpClock {
    rate: u32,
    base: u32,
    anchor: Option<(i64, Instant)>,
}

impl RtpClock {
    /// Largest tolerated difference between capture time and arrival time before re-anchoring.
    pub const MAX_SKEW: Duration = Duration::from_millis(500);

    /// A clock ticking at `rate` Hz that starts at RTP timestamp `base`.
    pub fn new(rate: u32, base: u32) -> Self {
        Self {
            rate,
            base,
            anchor: None,
        }
    }

    fn ticks(&self, micros: i128) -> u32 {
        let ticks = micros * i128::from(self.rate) / 1_000_000;
        // RTP time is modular: keep the low 32 bits of the two's complement value.
        u32::try_from(ticks.rem_euclid(1 << 32)).unwrap_or(0)
    }

    /// RTP time at `now` according to the current anchor.
    pub fn at(&self, now: Instant) -> u32 {
        match self.anchor {
            None => self.base,
            Some((_, at)) => {
                let micros = i128::try_from(now.saturating_duration_since(at).as_micros())
                    .unwrap_or(i128::MAX);
                self.base.wrapping_add(self.ticks(micros))
            }
        }
    }

    /// RTP timestamp of a frame captured at `pts_us` that reached the sender at `now`.
    pub fn stamp(&mut self, pts_us: i64, now: Instant) -> u32 {
        let Some((pts0, at)) = self.anchor else {
            self.anchor = Some((pts_us, now));
            return self.base;
        };
        let captured = i128::from(pts_us) - i128::from(pts0);
        let arrived = i128::try_from(now.saturating_duration_since(at).as_micros()).unwrap_or(0);
        let skew = (captured - arrived).unsigned_abs();
        if skew > Self::MAX_SKEW.as_micros() {
            let rtp_now = self.at(now);
            self.base = rtp_now;
            self.anchor = Some((pts_us, now));
            return rtp_now;
        }
        self.base.wrapping_add(self.ticks(captured))
    }

    /// Sample rate in Hz.
    pub fn rate(&self) -> u32 {
        self.rate
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::similar_names
)]
mod tests {
    use super::*;

    #[test]
    fn ntp_is_monotonic_and_scaled_in_seconds() {
        let t0 = Instant::now();
        let clock = NtpClock::with_wall(t0, Duration::from_secs(1_000));
        assert_eq!(clock.at(t0) >> 32, 1_000 + NTP_UNIX_OFFSET);
        let later = clock.at(t0 + Duration::from_millis(1500));
        assert_eq!(later >> 32, 1_001 + NTP_UNIX_OFFSET);
        assert_eq!((later & 0xffff_ffff) >> 31, 1, "half a second of fraction");
    }

    #[test]
    fn mid32_units_convert_both_ways() {
        let d = Duration::from_millis(250);
        let units = duration_to_mid32(d);
        let back = mid32_to_duration(units);
        assert!(back.abs_diff(d) < Duration::from_micros(50));
    }

    #[test]
    fn the_first_frame_gets_the_base_and_later_frames_follow_capture_time() {
        let t0 = Instant::now();
        let mut clock = RtpClock::new(90_000, 1_000);
        assert_eq!(clock.stamp(5_000_000, t0), 1_000);
        let ts = clock.stamp(5_100_000, t0 + Duration::from_millis(100));
        assert_eq!(ts, 1_000 + 9_000);
    }

    #[test]
    fn rtp_time_wraps_modulo_two_to_the_32() {
        let t0 = Instant::now();
        let mut clock = RtpClock::new(90_000, u32::MAX - 10);
        clock.stamp(0, t0);
        let ts = clock.stamp(1_000_000, t0 + Duration::from_secs(1));
        assert_eq!(ts, (u32::MAX - 10).wrapping_add(90_000));
    }

    #[test]
    fn a_capture_clock_that_jumps_re_anchors_without_going_backwards() {
        let t0 = Instant::now();
        let mut clock = RtpClock::new(90_000, 0);
        clock.stamp(0, t0);
        let before = clock.stamp(1_000_000, t0 + Duration::from_secs(1));
        let after = clock.stamp(900_000_000, t0 + Duration::from_millis(1033));
        assert!(after.wrapping_sub(before) < 90_000, "stays near wall time");
        let next = clock.stamp(900_033_000, t0 + Duration::from_millis(1066));
        assert_eq!(next.wrapping_sub(after), 2_970);
    }

    #[test]
    fn sender_report_time_matches_frame_time() {
        let t0 = Instant::now();
        let mut clock = RtpClock::new(90_000, 42);
        let ts = clock.stamp(777, t0);
        assert_eq!(clock.at(t0), ts);
        assert_eq!(
            clock.at(t0 + Duration::from_secs(2)),
            ts.wrapping_add(180_000)
        );
    }
}
