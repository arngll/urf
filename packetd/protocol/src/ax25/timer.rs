//! How long an AX.25 link waits.
//!
//! T1 is the acknowledgment timeout the link was configured with,
//! floored by the time a longest frame takes to go and come back on
//! the channel, so it never expires before an answer could have
//! arrived; that is the least it is.  It lengthens to what the link
//! measures the channel to need, as a `JacobsonKarels` estimator fed
//! the round trips the link marks (`RoundTrip`) makes it, and never
//! shortens below the least (ukza-1nl.10).  A question smaller than a
//! data frame is timed by its own size.
//!
//! NET/ROM transport keeps a `JacobsonKarels` of its own.

use std::num::NonZeroU32;
use std::time::Duration;

/// How long a link waits: T1, and a question's own time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Timing {
    /// The least T1 can be: as configured, floored by the channel.
    least: Duration,
    /// A longest frame's time on the air both ways.
    longest_both_ways: Duration,
    /// The link's speed, for timing a frame that is not the longest
    /// one.
    baud_rate: NonZeroU32,
    /// What the channel has been measured to need, once it has been.
    measured: Option<JacobsonKarels>,
}

/// How much longer than the least T1 goes, however slow the channel
/// measures: N2 retries at this is what a link that stops answering
/// costs.
const MOST_OVER_LEAST: u32 = 4;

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
        let longest_both_ways = both_ways(max_frame_octets, baud_rate);
        Self {
            least: configured.max(longest_both_ways),
            longest_both_ways,
            baud_rate,
            measured: None,
        }
    }

    /// T1: how long to wait for a frame to be acknowledged.
    ///
    /// What the channel has been measured to need (RFC 6298: the
    /// smoothed round trip and four times its variance), never less
    /// than the least and never more than [`MOST_OVER_LEAST`] times it;
    /// the least until anything is measured.
    pub fn t1(&self) -> Duration {
        self.measured
            .as_ref()
            .map_or(self.least, |measured| measured.rto().max(self.least))
    }

    /// A round trip the link measured: what T1 must cover, as the
    /// channel is answering.
    pub fn measured(&mut self, round_trip: Duration) {
        self.measured
            .get_or_insert_with(|| JacobsonKarels::new(None, self.least * MOST_OVER_LEAST))
            .update(round_trip);
    }

    /// What an enquiry's round trip is short of a data frame's: a
    /// longest frame's time on the air both ways, and the `turnaround`
    /// a peer may take before acknowledging data.
    pub fn poll_allowance(&self, turnaround: Duration) -> Duration {
        self.longest_both_ways + turnaround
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
        (both_ways(octets, self.baud_rate) + turnaround).min(self.t1())
    }
}

/// Jacobson/Karels RTT estimator (RFC 6298) for NET/ROM L4 sessions.
///
/// Tracks SRTT and RTTVAR for more robust timeout calculation than
/// simple EWMA; the RTO is capped at `max_rto`.  The circuit backs it
/// off on retry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JacobsonKarels {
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
                let srtt = u64::try_from(seed.as_micros()).unwrap_or(u64::MAX);
                Self {
                    srtt_us: srtt,
                    rttvar_us: srtt / 2,
                    max_rto_us: u64::try_from(max_rto.as_micros()).unwrap_or(u64::MAX),
                    has_sample: true,
                }
            }
            None => Self {
                srtt_us: 0,
                rttvar_us: 0,
                max_rto_us: u64::try_from(max_rto.as_micros()).unwrap_or(u64::MAX),
                has_sample: false,
            },
        }
    }

    /// Update with a new RTT measurement (RFC 6298 algorithm).
    pub fn update(&mut self, sample: Duration) {
        let r = u64::try_from(sample.as_micros()).unwrap_or(u64::MAX);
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

    /// Current smoothed RTT.
    #[cfg(test)]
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

    /// T1 adapts to the round trips the link measures: it lengthens
    /// when the channel answers slower than the operator assumed, and
    /// never shortens below what was configured and what the channel
    /// needs (ukza-1nl.10).
    #[test]
    fn t1_lengthens_to_what_the_link_measures_and_never_shortens_below_the_channel() {
        // 276 octets each way at 1200 baud is 3.68 s, more than the
        // configured three: the least T1 can be.
        let least = Duration::from_millis(3680);
        let mut timing = Timing::new(Duration::from_secs(3), baud(1200), 276);
        assert_eq!(timing.t1(), least);

        // A round trip of five seconds.  RFC 6298 makes the timeout
        // SRTT + 4 * RTTVAR = 5 + 10 = 15 s, and four times the least
        // is as long as T1 goes.
        timing.measured(Duration::from_secs(5));
        assert_eq!(timing.t1(), Duration::from_millis(14_720));

        // Then one of four: SRTT 4.875 s, RTTVAR 2.125 s, 13.375 s.
        timing.measured(Duration::from_secs(4));
        assert_eq!(timing.t1(), Duration::from_millis(13_375));

        // A channel that answers fast never brings T1 under the least.
        for _ in 0..40 {
            timing.measured(Duration::from_millis(100));
        }
        assert_eq!(timing.t1(), least);

        // An enquiry is a short frame answered at once: what it
        // measures is short of a longest frame's air time both ways
        // and the response delay a peer may take over data.
        assert_eq!(
            timing.poll_allowance(Duration::from_millis(500)),
            Duration::from_millis(4180)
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
    fn jk_rto_capped_at_max_rto() {
        let mut jk = JacobsonKarels::new(None, Duration::from_secs(10));
        jk.update(Duration::from_secs(5));
        // RTO = 5 + max(0.001, 4*2.5) = 5 + 10 = 15s, capped at 10s.
        assert_eq!(jk.rto(), Duration::from_secs(10));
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
