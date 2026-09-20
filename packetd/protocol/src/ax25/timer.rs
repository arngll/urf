//! How long an AX.25 link waits.
//!
//! T1 is the acknowledgment timeout the link was configured with,
//! floored by the time a longest frame takes to go and come back on
//! the channel, so it never expires before an answer could have
//! arrived.  A question smaller than a data frame is timed by its own
//! size.  T1 is not adapted to the round trips the link measures: an
//! estimator was written for that and never fed a sample, and ran the
//! configured T1 doubled (ukza-1nl.9); adapting it is ukza-1nl.10.
//!
//! NET/ROM transport keeps its own estimator, [`JacobsonKarels`],
//! which is fed.

use std::num::NonZeroU32;
use std::time::Duration;

/// How long a link waits: T1, and a question's own time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timing {
    /// T1, floored by the channel.
    t1: Duration,
    /// The link's speed, for timing a frame that is not the longest
    /// one.
    baud_rate: NonZeroU32,
}

/// How long `octets` take to go and come back at `baud_rate`.
fn both_ways(octets: u32, baud_rate: NonZeroU32) -> Duration {
    let bits = u64::from(octets) * 8;
    Duration::from_nanos((bits * 2 * 1_000_000_000) / u64::from(baud_rate.get()))
}

impl Timing {
    /// T1 as `configured`, unless a frame of `max_frame_octets` (N1
    /// and the overhead) cannot go and come back at `baud_rate` in
    /// it, in which case that is T1.
    pub fn new(configured: Duration, baud_rate: NonZeroU32, max_frame_octets: u32) -> Self {
        Self {
            t1: configured.max(both_ways(max_frame_octets, baud_rate)),
            baud_rate,
        }
    }

    /// T1: how long to wait for a frame to be acknowledged.
    pub fn t1(&self) -> Duration {
        self.t1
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
        (both_ways(octets, self.baud_rate) + turnaround).min(self.t1)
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
    fn t1_is_as_configured_unless_a_longest_frame_cannot_round_trip_in_it() {
        // 256 octets each way at 1200 baud is 4096 bits, 3.41 s.
        let floor = Duration::from_nanos(3_413_333_333);
        assert_eq!(
            Timing::new(Duration::from_secs(10), baud(1200), 256).t1(),
            Duration::from_secs(10)
        );
        assert_eq!(
            Timing::new(Duration::from_secs(3), baud(1200), 256).t1(),
            floor,
            "the configured three seconds cannot hold a round trip"
        );
        // Eight times the speed, an eighth of the floor.
        assert_eq!(
            Timing::new(Duration::from_secs(3), baud(9600), 256).t1(),
            Duration::from_secs(3),
        );
        assert_eq!(
            Timing::new(Duration::from_millis(100), baud(9600), 256).t1(),
            Duration::from_nanos(426_666_666),
        );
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
    /// back, and that is T1 on a link configured for less.  An XID of
    /// some fifty octets takes two thirds of a second, and waiting T1
    /// for it is what made negotiating expensive on a slow channel
    /// (ukza-7fy.28).
    #[test]
    fn a_small_question_is_not_waited_for_as_long_as_a_longest_frame() {
        let rtt = Timing::new(
            Duration::from_millis(3000),
            NonZeroU32::new(1200).unwrap(),
            256,
        );
        assert_eq!(rtt.t1(), Duration::from_nanos(3_413_333_333));

        // Fifty octets each way at 1200 baud is 667 ms, and the link
        // allows the peer 500 ms to answer.
        let asked = rtt.t1_for(50, Duration::from_millis(500));
        assert_eq!(asked, Duration::from_nanos(666_666_666 + 500_000_000));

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
        let fast = Timing::new(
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
