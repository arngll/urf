//! Adaptive timer computation for AX.25 data links.
//!
//! T1 is computed from measured round-trip time:
//! `T1 = max(t1_min, 2 * SRTT)` with linear backoff on retry.
//!
//! The T1 floor (`t1_min`) is derived from the physical link speed,
//! ensuring T1 never expires faster than a frame can physically
//! round-trip on the channel.

use std::num::NonZeroU32;
use std::time::Duration;

/// Adaptive T1 timer estimator based on measured RTT.
///
/// Uses 90/10 EWMA: `SRTT = 0.9 * SRTT + 0.1 * sample`.
/// T1 = max(t1_min, 2 * SRTT) with linear backoff on retry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RttEstimator {
    /// Smoothed round-trip time estimate.
    srtt: Duration,
    /// Minimum T1 derived from baud rate (physical floor).
    t1_min: Duration,
    /// The link's speed, for timing a frame that is not the longest
    /// one.
    baud_rate: NonZeroU32,
    /// Number of samples received.
    nsamples: usize,
}

impl RttEstimator {
    /// Create a new estimator.
    ///
    /// `initial_t1` is the configured T1 default, and is used as
    /// SRTT until the first sample is taken.  `baud_rate` is the
    /// link's BAUD rate, and `max_frame_octets` is the maximum
    /// frame size (N1 + overhead).
    ///
    /// The BAUD-rate floor sets the minimum T1 value, and is
    /// calculated based on the estimated RTT given the maximum
    /// frame size and speed.
    pub fn new(initial_t1: Duration, baud_rate: NonZeroU32, max_frame_octets: u32) -> Self {
        let frame_bits = max_frame_octets as u64 * 8;
        let baud_rate = baud_rate.get() as u64;

        // Estimate T1 in nanoseconds.
        let t1_min_ns = (frame_bits * 2 * 1_000_000_000) / baud_rate;
        let t1_min = Duration::from_nanos(t1_min_ns);
        Self {
            srtt: initial_t1,
            t1_min,
            baud_rate: NonZeroU32::new(baud_rate as u32).expect("a rate that came from one"),
            nsamples: 0,
        }
    }

    /// Update SRTT with a new RTT measurement.
    ///
    /// Uses 90/10 EWMA: `SRTT = 0.9 * SRTT + 0.1 * sample`.
    /// The first sample replaces the initial estimate entirely.
    pub fn update(&mut self, sample: Duration) {
        self.srtt = if self.nsamples > 0 {
            (self.srtt * 9 + sample) / 10
        } else {
            sample
        };
        self.nsamples += 1;
    }

    /// Current smoothed RTT estimate.
    pub fn srtt(&self) -> Duration {
        self.srtt
    }

    /// Compute T1: `max(t1_min, 2 * SRTT)`.
    pub fn t1(&self) -> Duration {
        let t1 = self.srtt * 2;
        t1.max(self.t1_min)
    }

    /// Compute T1 with linear backoff: `T1 * (retry + 1)`.
    pub fn t1_backoff(&self, retry: u8) -> Duration {
        self.t1() * (u32::from(retry) + 1)
    }

    /// The baud-rate-derived minimum T1.
    pub fn t1_min(&self) -> Duration {
        self.t1_min
    }

    /// How long to wait for the answer to a question of `octets`,
    /// allowing `turnaround` for the far end to compose it.
    ///
    /// T1 is the time a longest frame takes to go and come back, which
    /// is right for data and far too long for a small question.  An XID
    /// is some fifty octets; waiting a maximum-size exchange for it
    /// costs seconds on a slow channel and buys nothing, because
    /// failing to negotiate costs a capability rather than the call.
    /// So a question is timed by its own size, and by what the link
    /// already allows a peer for answering.
    ///
    /// Never longer than T1: a channel so slow that a small frame takes
    /// as long as a large one has nothing better to offer.
    pub fn t1_for(&self, octets: u32, turnaround: Duration) -> Duration {
        let bits = u64::from(octets) * 8;
        let both_ways =
            Duration::from_nanos((bits * 2 * 1_000_000_000) / u64::from(self.baud_rate.get()));
        (both_ways + turnaround).min(self.t1())
    }
}

/// Timer policy configuration for the port thread's timer store.
///
/// These policies control how the daemon manages T1/T2/T3 timers.
/// The protocol crate defines the policy; the daemon implements it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimerPolicy {
    /// T2 over-sampling factor.  T2 fires at this multiple of its
    /// nominal rate for tighter RTT measurement and faster delayed-ack
    /// response.  Typical: 6–8.
    pub t2_oversample: u8,
    /// Whether to pause T1/T3 countdown when DCD (carrier detect)
    /// indicates the channel is busy.  The physical channel is occupied,
    /// so timeouts are not meaningful.
    pub dcd_pause_timers: bool,
}

impl Default for TimerPolicy {
    fn default() -> Self {
        Self {
            t2_oversample: 8,
            dcd_pause_timers: true,
        }
    }
}

/// Jacobson/Karels RTT estimator (RFC 6298) for NET/ROM L4 sessions.
///
/// Tracks SRTT and RTTVAR for more robust timeout calculation than
/// simple EWMA.  Uses binary exponential backoff: `2^min(retries, 4)`,
/// capped at `max_rto`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JacobsonKarels {
    /// Smoothed RTT in microseconds.
    srtt_us: u64,
    /// RTT variance in microseconds.
    rttvar_us: u64,
    /// Maximum RTO (cap on backoff).
    max_rto_us: u64,
    /// Whether we have at least one sample.
    has_sample: bool,
}

impl JacobsonKarels {
    /// Create a new estimator, optionally seeded from a known SRTT.
    ///
    /// If `seed_srtt` is `None`, the first sample initializes SRTT.
    /// `max_rto` caps the exponential backoff (default: 600s).
    pub fn new(seed_srtt: Option<Duration>, max_rto: Duration) -> Self {
        match seed_srtt {
            Some(seed) => {
                let srtt = seed.as_micros() as u64;
                Self {
                    srtt_us: srtt,
                    rttvar_us: srtt / 2,
                    max_rto_us: max_rto.as_micros() as u64,
                    has_sample: true,
                }
            }
            None => Self {
                srtt_us: 0,
                rttvar_us: 0,
                max_rto_us: max_rto.as_micros() as u64,
                has_sample: false,
            },
        }
    }

    /// Update with a new RTT measurement (RFC 6298 algorithm).
    pub fn update(&mut self, sample: Duration) {
        let r = sample.as_micros() as u64;
        if !self.has_sample {
            // First measurement: SRTT = R, RTTVAR = R/2.
            self.srtt_us = r;
            self.rttvar_us = r / 2;
            self.has_sample = true;
        } else {
            // RTTVAR = (1 - 1/4) * RTTVAR + 1/4 * |SRTT - R|
            let diff = self.srtt_us.abs_diff(r);
            self.rttvar_us = (self.rttvar_us * 3 + diff) / 4;
            // SRTT = (1 - 1/8) * SRTT + 1/8 * R
            self.srtt_us = (self.srtt_us * 7 + r) / 8;
        }
    }

    /// Compute RTO: `SRTT + max(G, 4 * RTTVAR)` where G is clock
    /// granularity (1ms for our purposes).
    pub fn rto(&self) -> Duration {
        if !self.has_sample {
            return Duration::from_secs(3); // RFC 6298 default.
        }
        let g = 1000u64; // 1ms granularity in microseconds.
        let rto_us = self.srtt_us + g.max(self.rttvar_us * 4);
        Duration::from_micros(rto_us.min(self.max_rto_us))
    }

    /// RTO with binary exponential backoff: `RTO * 2^min(retries, 4)`.
    pub fn rto_backoff(&self, retries: u8) -> Duration {
        let base = self.rto();
        let shift = retries.min(4) as u32;
        let backed_off = base * (1u32 << shift);
        let cap = Duration::from_micros(self.max_rto_us);
        backed_off.min(cap)
    }

    /// Current smoothed RTT.
    pub fn srtt(&self) -> Duration {
        Duration::from_micros(self.srtt_us)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn baud(rate: u32) -> NonZeroU32 {
        NonZeroU32::new(rate).unwrap()
    }

    #[test]
    fn baud_rate_floor_1200() {
        // 256 bytes max frame, 1200 baud.
        // t1_min = 256 * 8 * 2 / 1200 = 4096 bits / 1200 = ~3.41s
        let est = RttEstimator::new(Duration::from_secs(3), baud(1200), 256);
        let t1_min = est.t1_min();
        // 256*8*2 = 4096 bits. 4096/1200 = 3.413s = 3413333us.
        assert_eq!(t1_min.as_micros(), 3_413_333);
    }

    #[test]
    fn baud_rate_floor_9600() {
        // 256 bytes max frame, 9600 baud.
        // t1_min = 256 * 8 * 2 / 9600 = 426.67ms
        let est = RttEstimator::new(Duration::from_secs(3), baud(9600), 256);
        assert_eq!(est.t1_min().as_micros(), 426_666);
    }

    #[test]
    fn initial_t1_uses_configured_value() {
        let est = RttEstimator::new(Duration::from_secs(3), baud(1200), 256);
        // T1 = max(t1_min=3.41s, 2 * srtt=6s) = 6s.
        assert_eq!(est.t1(), Duration::from_secs(6));
    }

    #[test]
    fn first_sample_replaces_initial() {
        let mut est = RttEstimator::new(Duration::from_secs(3), baud(9600), 256);
        est.update(Duration::from_millis(500));
        assert_eq!(est.srtt(), Duration::from_millis(500));
        // T1 = max(t1_min=426ms, 2 * 500ms = 1000ms) = 1000ms.
        assert_eq!(est.t1(), Duration::from_millis(1000));
    }

    #[test]
    fn ewma_smoothing() {
        let mut est = RttEstimator::new(Duration::from_millis(1000), baud(9600), 256);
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
        let mut est = RttEstimator::new(Duration::from_millis(3000), baud(1200), 256);
        // Very fast RTT — T1 should still be at least t1_min.
        est.update(Duration::from_millis(100));
        // T1 = max(3413ms, 2 * 100ms = 200ms) = 3413ms.
        assert_eq!(est.t1().as_micros(), 3_413_333);
    }

    #[test]
    fn linear_backoff() {
        let mut est = RttEstimator::new(Duration::from_millis(1000), baud(9600), 256);
        est.update(Duration::from_millis(500));
        let t1 = est.t1(); // 1000ms
        assert_eq!(est.t1_backoff(0), t1);
        assert_eq!(est.t1_backoff(1), t1 * 2);
        assert_eq!(est.t1_backoff(2), t1 * 3);
    }

    // --- Jacobson/Karels ---

    #[test]
    fn jk_first_sample_initializes() {
        let mut jk = JacobsonKarels::new(None, Duration::from_secs(600));
        jk.update(Duration::from_millis(200));
        assert_eq!(jk.srtt(), Duration::from_millis(200));
    }

    #[test]
    fn jk_rfc6298_default_before_sample() {
        let jk = JacobsonKarels::new(None, Duration::from_secs(600));
        assert_eq!(jk.rto(), Duration::from_secs(3));
    }

    #[test]
    fn jk_seeded_from_known_srtt() {
        let jk = JacobsonKarels::new(Some(Duration::from_millis(500)), Duration::from_secs(600));
        assert_eq!(jk.srtt(), Duration::from_millis(500));
    }

    #[test]
    fn jk_rto_includes_variance() {
        let mut jk = JacobsonKarels::new(None, Duration::from_secs(600));
        jk.update(Duration::from_millis(100));
        // After first sample: SRTT=100ms, RTTVAR=50ms.
        // RTO = SRTT + max(1ms, 4*RTTVAR) = 100 + 200 = 300ms.
        assert_eq!(jk.rto(), Duration::from_millis(300));
    }

    #[test]
    fn jk_binary_exponential_backoff() {
        let mut jk = JacobsonKarels::new(None, Duration::from_secs(600));
        jk.update(Duration::from_millis(100));
        let rto = jk.rto(); // 300ms
        assert_eq!(jk.rto_backoff(0), rto);
        assert_eq!(jk.rto_backoff(1), rto * 2);
        assert_eq!(jk.rto_backoff(2), rto * 4);
        assert_eq!(jk.rto_backoff(3), rto * 8);
        assert_eq!(jk.rto_backoff(4), rto * 16);
        // Capped at 4: retry 5 same as retry 4.
        assert_eq!(jk.rto_backoff(5), rto * 16);
    }

    #[test]
    fn jk_backoff_capped_at_max_rto() {
        let mut jk = JacobsonKarels::new(None, Duration::from_secs(10));
        jk.update(Duration::from_secs(5));
        // RTO = 5 + max(0.001, 4*2.5) = 5 + 10 = 15s, capped at 10s.
        assert_eq!(jk.rto(), Duration::from_secs(10));
        // Backoff also capped.
        assert_eq!(jk.rto_backoff(4), Duration::from_secs(10));
    }

    #[test]
    fn jk_convergence() {
        let mut jk = JacobsonKarels::new(None, Duration::from_secs(600));
        // Feed steady 100ms samples.
        for _ in 0..20 {
            jk.update(Duration::from_millis(100));
        }
        // SRTT should converge near 100ms.
        let srtt = jk.srtt().as_millis();
        assert!((95..=105).contains(&srtt), "SRTT={srtt}ms");
    }

    /// A question is timed by its own size, not by a longest frame's.
    ///
    /// At 1200 baud a 256-octet frame takes 3.4 seconds to go and come
    /// back, and T1 on a fresh link is twice the configured 3 seconds,
    /// so six.  An XID of some fifty octets takes two thirds of a
    /// second, and waiting six for it is what made negotiating expensive
    /// on a slow channel (ukza-7fy.28).
    #[test]
    fn a_small_question_is_not_waited_for_as_long_as_a_longest_frame() {
        let rtt = RttEstimator::new(
            Duration::from_millis(3000),
            NonZeroU32::new(1200).unwrap(),
            256,
        );
        assert_eq!(rtt.t1(), Duration::from_millis(6000));

        // Fifty octets each way at 1200 baud is 667 ms, and the link
        // allows the peer 500 ms to answer.
        let asked = rtt.t1_for(50, Duration::from_millis(500));
        assert_eq!(asked, Duration::from_nanos(666_666_666 + 500_000_000));
        assert!(asked < rtt.t1() / 4);

        // A question as long as a longest frame is timed as one, and
        // never longer: T1 is what a link with nothing better falls
        // back to.
        assert_eq!(
            rtt.t1_for(4096, Duration::from_millis(500)),
            rtt.t1(),
            "a frame too big for the channel gets T1 and no more"
        );

        // And it scales with the channel: ten times the speed, a tenth
        // of the air time, with the turnaround allowance unchanged.
        let fast = RttEstimator::new(
            Duration::from_millis(3000),
            NonZeroU32::new(12000).unwrap(),
            256,
        );
        assert_eq!(
            fast.t1_for(50, Duration::from_millis(500)),
            Duration::from_nanos(66_666_666 + 500_000_000)
        );
    }
}
