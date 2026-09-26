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

    /// The same channel timed afresh for a link that waits `configured`
    /// and sends frames of up to `max_frame_octets`: what a negotiation
    /// that settles T1 or N1 leaves.
    pub fn retimed(&self, configured: Duration, max_frame_octets: u32) -> Self {
        Self::new(configured, self.baud_rate, max_frame_octets)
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
}

#[cfg(test)]
mod tests;
