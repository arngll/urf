//! Carrier-detect edge tracker.
//!
//! A pure state machine that converts a busy decision for each sample
//! into edge-triggered DCD events, with a configurable deassert hold time.
//!
//! Design: [dcd-streaming](/docs/timberwolf/design/dcd-streaming.md)

pub(crate) const BUSY_AT_START: bool = true;

/// Tracks DCD (Data Carrier Detect) state transitions.
///
/// DCD is asserted as soon as a signal is present.  It is deasserted only
/// after the signal has been absent for `hold_samples` consecutive samples.
pub(crate) struct DcdTracker {
    active: bool,
    hold_remaining: usize,
    hold_samples: usize,
    muted: bool,
}

impl DcdTracker {
    /// Create a new tracker.
    ///
    /// `hold_time_ms` is how long the signal must be absent before DCD is
    /// deasserted.  It is converted to samples at `sample_rate`.
    pub fn new(hold_time_ms: f64, sample_rate: f32) -> Self {
        let hold_samples = ((hold_time_ms / 1000.0) * f64::from(sample_rate)).round() as usize;
        Self { active: BUSY_AT_START, hold_remaining: hold_samples, hold_samples, muted: false }
    }

    /// Feed the busy decision for one sample.
    ///
    /// Returns `Some(true)` when DCD is asserted, `Some(false)` when it is
    /// deasserted, and `None` if it does not change.
    pub fn update(&mut self, heard: bool) -> Option<bool> {
        let signal_present = heard && !self.muted;
        if signal_present {
            self.hold_remaining = self.hold_samples;
            if !self.active {
                self.active = true;
                return Some(true);
            }
        } else if self.active {
            self.hold_remaining = self.hold_remaining.saturating_sub(1);
            if self.hold_remaining == 0 {
                self.active = false;
                return Some(false);
            }
        }
        None
    }

    /// Mute the receiver while the channel's own transmitter is keyed.
    pub fn mute(&mut self, muted: bool) {
        self.muted = muted;
    }

    pub fn is_muted(&self) -> bool {
        self.muted
    }

    pub fn deafen(&mut self) -> Option<bool> {
        self.hold_remaining = self.hold_samples;
        let was_active = std::mem::replace(&mut self.active, true);
        if was_active { None } else { Some(true) }
    }

    /// Current DCD state.
    #[cfg(test)]
    pub fn is_active(&self) -> bool {
        self.active
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracker() -> DcdTracker {
        // 10 ms at 1000 samples a second is 10 samples.
        DcdTracker::new(10.0, 1000.0)
    }

    fn clear() -> DcdTracker {
        let mut t = tracker();
        while t.is_active() {
            t.update(false);
        }
        t
    }

    #[test]
    fn cold_start_is_busy_until_the_hold_expires_without_a_signal() {
        let mut t = tracker();
        assert!(t.is_active());
        for _ in 0..9 {
            assert_eq!(t.update(false), None);
        }
        assert_eq!(t.update(false), Some(false));
        assert!(!t.is_active());
    }

    #[test]
    fn assert_edge_on_first_true() {
        let mut t = clear();
        assert_eq!(t.update(true), Some(true));
        assert!(t.is_active());
    }

    #[test]
    fn no_edge_while_still_active() {
        let mut t = clear();
        assert_eq!(t.update(true), Some(true));
        // Later samples with a signal produce no edge.
        for _ in 0..20 {
            assert_eq!(t.update(true), None);
        }
        assert!(t.is_active());
    }

    #[test]
    fn deassert_after_hold_expires() {
        let mut t = tracker();
        t.update(true); // assert

        // Feed false for exactly hold_samples.
        for i in 0..10 {
            let result = t.update(false);
            if i < 9 {
                assert_eq!(result, None, "should not deassert at sample {i}");
                assert!(t.is_active());
            } else {
                // Deassert on the 10th false sample.
                assert_eq!(result, Some(false), "should deassert at sample {i}");
                assert!(!t.is_active());
            }
        }
    }

    #[test]
    fn hold_reset_on_reassert() {
        let mut t = tracker();
        t.update(true); // assert

        // Use up 5 of the 10 hold samples.
        for _ in 0..5 {
            assert_eq!(t.update(false), None);
        }

        // When the signal returns, the hold restarts and DCD stays active.
        assert_eq!(t.update(true), None); // no edge, already active
        assert!(t.is_active());

        // It now takes another 10 samples of silence to deassert.
        for i in 0..10 {
            let result = t.update(false);
            if i < 9 {
                assert_eq!(result, None);
            } else {
                assert_eq!(result, Some(false));
            }
        }
    }

    #[test]
    fn rapid_toggling_never_deasserts() {
        let mut t = tracker();
        t.update(true); // assert

        // The signal alternates, so it is never absent for long enough.
        for _ in 0..100 {
            assert_eq!(t.update(false), None);
            assert_eq!(t.update(true), None);
        }
        assert!(t.is_active());
    }

    #[test]
    fn hold_time_parameterization() {
        // 5ms hold at 2000 Hz = 10 samples.
        let mut t = DcdTracker::new(5.0, 2000.0);
        t.update(true);

        for i in 0..10 {
            let result = t.update(false);
            if i < 9 {
                assert_eq!(result, None);
            } else {
                assert_eq!(result, Some(false));
            }
        }
    }

    #[test]
    fn reassert_after_deassert_produces_edge() {
        let mut t = clear();

        assert_eq!(t.update(true), Some(true));

        for _ in 0..10 {
            t.update(false);
        }
        assert!(!t.is_active());

        assert_eq!(t.update(true), Some(true));
        assert!(t.is_active());
    }

    #[test]
    fn three_edges_delivered_on_dropout_and_reassert() {
        let mut t = clear();

        // Edge 1: assert.
        assert_eq!(t.update(true), Some(true));

        // Edge 2: deassert after hold.
        for _ in 0..9 {
            t.update(false);
        }
        assert_eq!(t.update(false), Some(false));

        // Edge 3: reassert.
        assert_eq!(t.update(true), Some(true));
    }

    #[test]
    fn a_muted_receiver_does_not_hear_its_own_carrier() {
        let mut t = clear();
        t.mute(true);
        for _ in 0..20 {
            assert_eq!(t.update(true), None);
        }
        t.mute(false);
        assert_eq!(t.update(false), None);
        assert!(!t.is_active());
    }

    #[test]
    fn a_receiver_that_cannot_hear_is_busy_until_the_hold_expires_after_it_hears_again() {
        let mut t = clear();
        assert_eq!(t.deafen(), Some(true));
        assert!(t.is_active());
        for _ in 0..9 {
            assert_eq!(t.update(false), None);
        }
        assert_eq!(t.update(false), Some(false));
    }

    #[test]
    fn a_receiver_that_stops_hearing_during_a_carrier_stays_busy_without_an_edge() {
        let mut t = tracker();
        assert_eq!(t.update(true), Some(true));
        for _ in 0..9 {
            assert_eq!(t.update(false), None);
        }
        assert_eq!(t.deafen(), None);
        for _ in 0..9 {
            assert_eq!(t.update(false), None);
        }
        assert_eq!(t.update(false), Some(false));
    }

    #[test]
    fn a_muted_receiver_that_cannot_hear_is_busy() {
        let mut t = tracker();
        t.mute(true);
        assert_eq!(t.deafen(), Some(true));
        assert!(t.is_active());
    }

    #[test]
    fn a_carrier_heard_before_keying_holds_only_its_own_time() {
        let mut t = tracker();
        assert_eq!(t.update(true), Some(true));
        t.mute(true);
        for _ in 0..9 {
            assert_eq!(t.update(true), None);
        }
        assert_eq!(t.update(true), Some(false));
    }
}
