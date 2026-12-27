// SPDX-License-Identifier: ISC

//! Forwarding history types for the HADR (Historical Adaptive Dynamic
//! Routing) algorithm.
//!
//! These types report the per-partner, per-destination forwarding
//! statistics the HADR store keeps and selects partners by.

use std::time::Duration;

use bstr::BString;
use urf::station;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Delivered { rtt: Duration, bytes: u64 },
    Failed { rtt: Duration },
}

impl Outcome {
    pub fn rtt(self) -> Duration {
        match self {
            Self::Delivered { rtt, .. } | Self::Failed { rtt } => rtt,
        }
    }
}

/// Per-partner statistics for forwarding to a specific destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartnerStats {
    /// Station identifier of the forward partner.
    pub id: station::Id,
    /// Exponential weighted moving average round-trip time.
    pub avg_rtt: Duration,
    /// Number of successful forwards via this partner.
    pub success_count: u32,
    /// Number of failed forwards via this partner.
    pub fail_count: u32,
    /// Total bytes forwarded in the observation window.
    pub total_bytes: u64,
    /// Hop count (from NET/ROM neighbor quality).
    pub hops: u8,
}

impl PartnerStats {
    /// The success rate as a value in `[0.0, 1.0]`, once an attempt
    /// has been made.
    pub fn success_rate(&self) -> Option<f64> {
        let total = self.success_count + self.fail_count;
        (total > 0).then(|| f64::from(self.success_count) / f64::from(total))
    }
}

/// Per-destination forwarding history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DestinationHistory {
    /// Destination identifier (callsign or hierarchical address).
    pub dst: BString,
    /// Per-partner statistics.
    pub partners: Vec<PartnerStats>,
    /// Currently selected partner (from last HADR selection).
    pub selected_partner: Option<station::Id>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_success_rate_is_the_share_of_attempts_that_succeeded() {
        let rate = |success_count, fail_count| {
            PartnerStats {
                id: "N0ARY".parse::<station::Id>().unwrap(),
                avg_rtt: Duration::ZERO,
                success_count,
                fail_count,
                total_bytes: 0,
                hops: 0,
            }
            .success_rate()
        };
        assert_eq!(rate(0, 0), None);
        assert_eq!(rate(10, 0), Some(1.0));
        assert_eq!(rate(7, 3), Some(0.7));
    }
}
