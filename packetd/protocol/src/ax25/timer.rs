//! Adaptive timer computation for AX.25 data links.
//!
//! T1 is computed from measured round-trip time:
//! `T1 = max(t1_min, 2 * SRTT)` with linear backoff on retry.
//!
//! The T1 floor (`t1_min`) is derived from the physical link speed,
//! ensuring T1 never expires faster than a frame can physically
//! round-trip on the channel.

use std::time::Duration;

/// Adaptive T1 timer estimator based on measured RTT.
///
/// Uses 90/10 EWMA: `SRTT = 0.9 * SRTT + 0.1 * sample`.
/// T1 = max(t1_min, 2 * SRTT) with linear backoff on retry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RttEstimator {
    /// Smoothed round-trip time estimate.
    srtt_us: u64,
    /// Minimum T1 derived from baud rate (physical floor).
    t1_min_us: u64,
    /// Whether we have at least one RTT sample.
    has_sample: bool,
}

impl RttEstimator {
    /// Create a new estimator.
    ///
    /// `initial_t1` is the configured T1 default (used as SRTT until
    /// the first measurement).  `baud_rate` is the link's bit rate.
    /// `max_frame_octets` is the maximum frame size (N1 + overhead).
    ///
    /// The baud-rate floor: `t1_min = (max_frame_octets * 8 * 2) / baud_rate`
    /// — the time for a max-size frame to be transmitted and a response
    /// to come back.
    pub fn new(initial_t1: Duration, baud_rate: u32, max_frame_octets: u32) -> Self {
        let frame_bits = max_frame_octets * 8;
        // Round-trip: frame out + response back = 2x frame time.
        let t1_min_us = if baud_rate > 0 {
            (frame_bits as u64 * 2 * 1_000_000) / baud_rate as u64
        } else {
            0
        };
        Self {
            srtt_us: initial_t1.as_micros() as u64,
            t1_min_us,
            has_sample: false,
        }
    }

    /// Update SRTT with a new RTT measurement.
    ///
    /// Uses 90/10 EWMA: `SRTT = 0.9 * SRTT + 0.1 * sample`.
    /// The first sample replaces the initial estimate entirely.
    pub fn update(&mut self, sample: Duration) {
        let sample_us = sample.as_micros() as u64;
        if self.has_sample {
            // EWMA: 90/10 weighting.
            self.srtt_us = (self.srtt_us * 9 + sample_us) / 10;
        } else {
            self.srtt_us = sample_us;
            self.has_sample = true;
        }
    }

    /// Current smoothed RTT estimate.
    pub fn srtt(&self) -> Duration {
        Duration::from_micros(self.srtt_us)
    }

    /// Compute T1: `max(t1_min, 2 * SRTT)`.
    pub fn t1(&self) -> Duration {
        let t1_us = self.srtt_us * 2;
        Duration::from_micros(t1_us.max(self.t1_min_us))
    }

    /// Compute T1 with linear backoff: `T1 * (retry + 1)`.
    pub fn t1_backoff(&self, retry: u8) -> Duration {
        self.t1() * (retry as u32 + 1)
    }

    /// The baud-rate-derived minimum T1.
    pub fn t1_min(&self) -> Duration {
        Duration::from_micros(self.t1_min_us)
    }
}

/// Map modulation type name to baud rate.
///
/// These are the modulation types reported by Timberwolf's `ListChannels`.
pub fn baud_rate_for_modulation(modulation: &str) -> Option<u32> {
    match modulation {
        "AFSK1200" => Some(1200),
        "G3RUH9600" => Some(9600),
        "FSK9600" => Some(9600),
        "FSK4800" => Some(4800),
        "PSK31" => Some(31),
        "PSK63" => Some(63),
        "PACTOR" => Some(200),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baud_rate_floor_1200() {
        // 256 bytes max frame, 1200 baud.
        // t1_min = 256 * 8 * 2 / 1200 = 3413 bits / 1200 = ~3.41s
        let est = RttEstimator::new(Duration::from_secs(3), 1200, 256);
        let t1_min = est.t1_min();
        // 256*8*2 = 4096 bits. 4096/1200 = 3.413s = 3413333us.
        assert_eq!(t1_min.as_micros(), 3_413_333);
    }

    #[test]
    fn baud_rate_floor_9600() {
        // 256 bytes max frame, 9600 baud.
        // t1_min = 256 * 8 * 2 / 9600 = 426.67ms
        let est = RttEstimator::new(Duration::from_secs(3), 9600, 256);
        assert_eq!(est.t1_min().as_micros(), 426_666);
    }

    #[test]
    fn initial_t1_uses_configured_value() {
        let est = RttEstimator::new(Duration::from_millis(3000), 1200, 256);
        // T1 = max(t1_min=3.41s, 2 * srtt=6s) = 6s.
        assert_eq!(est.t1(), Duration::from_secs(6));
    }

    #[test]
    fn first_sample_replaces_initial() {
        let mut est = RttEstimator::new(Duration::from_millis(3000), 9600, 256);
        est.update(Duration::from_millis(500));
        assert_eq!(est.srtt(), Duration::from_millis(500));
        // T1 = max(t1_min=426ms, 2 * 500ms = 1000ms) = 1000ms.
        assert_eq!(est.t1(), Duration::from_millis(1000));
    }

    #[test]
    fn ewma_smoothing() {
        let mut est = RttEstimator::new(Duration::from_millis(1000), 9600, 256);
        est.update(Duration::from_millis(1000));
        assert_eq!(est.srtt(), Duration::from_millis(1000));

        // Second sample: SRTT = 0.9 * 1000 + 0.1 * 500 = 950ms.
        est.update(Duration::from_millis(500));
        assert_eq!(est.srtt(), Duration::from_millis(950));

        // Third sample: SRTT = 0.9 * 950 + 0.1 * 500 = 905ms.
        est.update(Duration::from_millis(500));
        assert_eq!(est.srtt(), Duration::from_millis(905));
    }

    #[test]
    fn t1_respects_floor() {
        let mut est = RttEstimator::new(Duration::from_millis(3000), 1200, 256);
        // Very fast RTT — T1 should still be at least t1_min.
        est.update(Duration::from_millis(100));
        // T1 = max(3413ms, 2 * 100ms = 200ms) = 3413ms.
        assert_eq!(est.t1().as_micros(), 3_413_333);
    }

    #[test]
    fn linear_backoff() {
        let mut est = RttEstimator::new(Duration::from_millis(1000), 9600, 256);
        est.update(Duration::from_millis(500));
        let t1 = est.t1(); // 1000ms
        assert_eq!(est.t1_backoff(0), t1);
        assert_eq!(est.t1_backoff(1), t1 * 2);
        assert_eq!(est.t1_backoff(2), t1 * 3);
    }

    #[test]
    fn modulation_lookup() {
        assert_eq!(baud_rate_for_modulation("AFSK1200"), Some(1200));
        assert_eq!(baud_rate_for_modulation("G3RUH9600"), Some(9600));
        assert_eq!(baud_rate_for_modulation("UNKNOWN"), None);
    }
}
