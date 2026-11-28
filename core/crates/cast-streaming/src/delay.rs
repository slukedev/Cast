//! Adaptive playout delay: how much buffering the receiver should keep.
//!
//! The receiver holds frames for the playout delay before showing them, which is the room the
//! sender has to repair loss and absorb jitter. Too little and Wi-Fi hiccups become stutter; too
//! much and the mirror lags. The controller raises the delay quickly when loss or slow
//! acknowledgements show the network struggling and lowers it slowly after a long calm spell.

use std::time::{Duration, Instant};

/// Limits and pacing of the controller.
#[derive(Debug, Clone, Copy)]
pub struct DelayConfig {
    /// Delay the receiver starts with, from the OFFER.
    pub initial_ms: u16,
    /// Lowest delay ever requested.
    pub min_ms: u16,
    /// Highest delay ever requested.
    pub max_ms: u16,
    /// Calm time required before the delay is lowered a step.
    pub calm_before_lowering: Duration,
    /// Minimum time between two changes.
    pub change_interval: Duration,
}

impl DelayConfig {
    /// A controller starting at `initial_ms` within 80 to 450 ms.
    pub fn new(initial_ms: u16) -> Self {
        Self {
            initial_ms,
            min_ms: 80,
            max_ms: 450,
            calm_before_lowering: Duration::from_secs(10),
            change_interval: Duration::from_secs(2),
        }
    }
}

/// What happened since the previous observation.
#[derive(Debug, Clone, Copy, Default)]
pub struct DelaySample {
    /// Packets sent, retransmissions excluded.
    pub packets: u64,
    /// Packets the receiver reported missing.
    pub nacked: u64,
    /// 95th percentile of the time from sending a frame to its acknowledgement.
    pub ack_p95: Option<Duration>,
}

/// See the module documentation.
#[derive(Debug)]
pub struct DelayController {
    config: DelayConfig,
    target_ms: u16,
    last_change: Option<Instant>,
    calm_since: Option<Instant>,
}

impl DelayController {
    /// Starts at the configured initial delay.
    pub fn new(config: DelayConfig) -> Self {
        Self {
            target_ms: config.initial_ms.clamp(config.min_ms, config.max_ms),
            config,
            last_change: None,
            calm_since: None,
        }
    }

    /// The delay currently wanted.
    pub fn target_ms(&self) -> u16 {
        self.target_ms
    }

    /// Feeds one interval of observations; returns a new delay when it should change.
    ///
    /// Loss repair is what the playout buffer pays for, so loss drives the decision. Slow
    /// acknowledgements only count when they are slower than the buffer itself: receivers batch
    /// their acknowledgements, so a latency near the buffer size is normal.
    pub fn observe(&mut self, now: Instant, sample: DelaySample) -> Option<u16> {
        if sample.packets == 0 {
            return None;
        }
        let target = f64::from(self.target_ms);
        let p95_ms = sample.ack_p95.map_or(0.0, |p| p.as_secs_f64() * 1000.0);
        let loss = f64::from(u32::try_from(sample.nacked).unwrap_or(u32::MAX))
            / f64::from(u32::try_from(sample.packets).unwrap_or(u32::MAX));
        let lossy = sample.nacked >= 5 && loss > 0.06;
        let late = p95_ms > target * 1.5;
        let settled = self
            .last_change
            .is_none_or(|t| now.saturating_duration_since(t) >= self.config.change_interval);
        if lossy || late {
            self.calm_since = Some(now);
            if !settled {
                return None;
            }
            return self.change(now, (target * 1.25).max(p95_ms * 1.5 + 40.0));
        }
        if p95_ms >= target * 0.6 || loss >= 0.03 {
            self.calm_since = Some(now);
            return None;
        }
        let calm_since = *self.calm_since.get_or_insert(now);
        if settled && now.saturating_duration_since(calm_since) >= self.config.calm_before_lowering
        {
            self.calm_since = Some(now);
            return self.change(now, target * 0.85);
        }
        None
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn change(&mut self, now: Instant, wanted: f64) -> Option<u16> {
        let next = wanted
            .round()
            .clamp(f64::from(self.config.min_ms), f64::from(self.config.max_ms));
        let next = next as u16;
        if next == self.target_ms {
            return None;
        }
        self.target_ms = next;
        self.last_change = Some(now);
        Some(next)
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

    fn calm(ms: u64) -> DelaySample {
        DelaySample {
            packets: 1000,
            nacked: 0,
            ack_p95: Some(Duration::from_millis(ms)),
        }
    }

    #[test]
    fn loss_raises_the_delay_quickly() {
        let t0 = Instant::now();
        let mut c = DelayController::new(DelayConfig::new(200));
        let lossy = DelaySample {
            packets: 100,
            nacked: 8,
            ack_p95: Some(Duration::from_millis(40)),
        };
        assert_eq!(c.observe(t0, lossy), Some(250));
        assert_eq!(
            c.observe(t0 + Duration::from_secs(1), lossy),
            None,
            "rate limited"
        );
        assert_eq!(c.observe(t0 + Duration::from_secs(3), lossy), Some(313));
    }

    #[test]
    fn acks_slower_than_the_buffer_raise_the_delay_to_cover_them() {
        let t0 = Instant::now();
        let mut c = DelayController::new(DelayConfig::new(200));
        let next = c.observe(t0, calm(400)).unwrap();
        assert_eq!(next, 450, "covers the acks, capped at the maximum");
    }

    #[test]
    fn acks_a_bit_slower_than_normal_do_not_matter() {
        let t0 = Instant::now();
        let mut c = DelayController::new(DelayConfig::new(200));
        assert_eq!(c.observe(t0, calm(160)), None);
    }

    #[test]
    fn a_long_calm_spell_lowers_it_one_step() {
        let t0 = Instant::now();
        let mut c = DelayController::new(DelayConfig::new(300));
        assert_eq!(c.observe(t0, calm(20)), None);
        assert_eq!(c.observe(t0 + Duration::from_secs(5), calm(20)), None);
        assert_eq!(c.observe(t0 + Duration::from_secs(11), calm(20)), Some(255));
        assert_eq!(c.observe(t0 + Duration::from_secs(12), calm(20)), None);
    }

    #[test]
    fn the_delay_stays_inside_its_limits() {
        let t0 = Instant::now();
        let mut c = DelayController::new(DelayConfig::new(300));
        let awful = calm(900);
        assert_eq!(c.observe(t0, awful), Some(450));
        assert_eq!(c.observe(t0 + Duration::from_secs(5), awful), None);
        let mut low = DelayController::new(DelayConfig::new(90));
        for s in 0..60 {
            low.observe(t0 + Duration::from_secs(s * 3), calm(1));
        }
        assert!(low.target_ms() >= 80);
    }

    #[test]
    fn an_idle_interval_changes_nothing() {
        let t0 = Instant::now();
        let mut c = DelayController::new(DelayConfig::new(200));
        assert_eq!(c.observe(t0, DelaySample::default()), None);
    }
}
