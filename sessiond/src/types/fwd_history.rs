// SPDX-License-Identifier: MIT

//! Forwarding history types for the HADR (Historical Adaptive Dynamic
//! Routing) algorithm.
//!
//! These types track per-partner, per-destination forwarding statistics
//! that the HADR algorithm uses to dynamically select optimal forwarding
//! partners.

use std::time::Duration;

use jiff::Timestamp;

use crate::types::station;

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
///
/// Tracks round-trip time, success/failure counts, byte volume, and
/// hop count.  The HADR algorithm scores partners using these metrics.
#[derive(Clone, Debug)]
pub struct PartnerStats {
    /// Station identifier of the forward partner.
    pub id: station::Id,
    /// Last measured round-trip time.
    pub last_rtt: Duration,
    /// Exponential weighted moving average round-trip time.
    pub avg_rtt: Duration,
    /// Timestamp of the last forwarding attempt.
    pub last_attempt: Timestamp,
    /// Number of successful forwards via this partner.
    pub success_count: u32,
    /// Number of failed forwards via this partner.
    pub fail_count: u32,
    /// Total bytes forwarded in the observation window.
    pub total_bytes: u64,
    /// Hop count (from NET/ROM neighbor quality).
    pub hops: u8,
    /// Timestamp of the last stats update.
    pub last_updated: Timestamp,
}

impl PartnerStats {
    /// Create a new entry for a partner with no historical data.
    pub fn new(id: station::Id) -> Self {
        Self {
            id,
            last_rtt: Duration::ZERO,
            avg_rtt: Duration::ZERO,
            last_attempt: Timestamp::UNIX_EPOCH,
            success_count: 0,
            fail_count: 0,
            total_bytes: 0,
            hops: 0,
            last_updated: Timestamp::UNIX_EPOCH,
        }
    }

    /// Compute the success rate as a value in `[0.0, 1.0]`.
    ///
    /// Returns 0.0 if no attempts have been made.
    pub fn success_rate(&self) -> f64 {
        let total = self.success_count + self.fail_count;
        if total == 0 {
            return 0.0;
        }
        f64::from(self.success_count) / f64::from(total)
    }
}

/// Per-destination forwarding history.
///
/// Collects [`PartnerStats`] for each partner that has been used (or
/// could be used) to forward mail to this destination, and remembers
/// the currently selected partner.
#[derive(Clone, Debug)]
pub struct DestinationHistory {
    /// Destination identifier (callsign or hierarchical address).
    pub dst: String,
    /// Per-partner statistics.
    pub partners: Vec<PartnerStats>,
    /// Currently selected partner (from last HADR selection).
    pub selected_partner: Option<station::Id>,
    /// Timestamp of the last automatic reselection.
    pub last_auto_select: Timestamp,
}

impl DestinationHistory {
    /// Create a new (empty) history entry for a destination.
    pub fn new(dst: String) -> Self {
        Self {
            dst,
            partners: Vec::new(),
            selected_partner: None,
            last_auto_select: Timestamp::UNIX_EPOCH,
        }
    }

    /// Find a partner's stats by station identifier, or `None`.
    pub fn find_partner(&self, id: &station::Id) -> Option<&PartnerStats> {
        self.partners.iter().find(|p| p.id == *id)
    }

    /// Get or create a partner's stats entry.
    pub fn get_or_create_partner(&mut self, id: &station::Id) -> &mut PartnerStats {
        let pos = match self.partners.iter().position(|p| p.id == *id) {
            Some(i) => i,
            None => {
                self.partners.push(PartnerStats::new(id.clone()));
                self.partners.len() - 1
            }
        };
        &mut self.partners[pos]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    #[test]
    fn partner_stats_success_rate_no_attempts() {
        let stats = PartnerStats::new(id("N0ARY"));
        assert_eq!(stats.success_rate(), 0.0);
    }

    #[test]
    fn partner_stats_success_rate_all_success() {
        let mut stats = PartnerStats::new(id("N0ARY"));
        stats.success_count = 10;
        stats.fail_count = 0;
        assert_eq!(stats.success_rate(), 1.0);
    }

    #[test]
    fn partner_stats_success_rate_mixed() {
        let mut stats = PartnerStats::new(id("N0ARY"));
        stats.success_count = 7;
        stats.fail_count = 3;
        assert!((stats.success_rate() - 0.7).abs() < f64::EPSILON);
    }

    #[test]
    fn destination_history_find_partner() {
        let mut hist = DestinationHistory::new("WL2K".into());
        hist.partners.push(PartnerStats::new(id("N0ARY")));
        hist.partners.push(PartnerStats::new(id("W5XYZ")));

        assert!(hist.find_partner(&id("N0ARY")).is_some());
        assert!(hist.find_partner(&id("W5XYZ")).is_some());
        assert!(hist.find_partner(&id("N0CALL")).is_none());
    }

    #[test]
    fn destination_history_get_or_create() {
        let mut hist = DestinationHistory::new("WL2K".into());
        assert!(hist.partners.is_empty());

        hist.get_or_create_partner(&id("N0ARY"));
        assert_eq!(hist.partners.len(), 1);
        assert_eq!(hist.partners[0].id, id("N0ARY"));

        // Calling again does not duplicate.
        hist.get_or_create_partner(&id("N0ARY"));
        assert_eq!(hist.partners.len(), 1);
    }
}
