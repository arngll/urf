//! Carrier-detect edge tracker.
//!
//! Pure state machine that converts a per-sample squelch decision into
//! edge-triggered DCD events with configurable deassert hold time.
//! Design: [dcd-streaming](/docs/timberwolf/design/dcd-streaming.md)

/// Tracks DCD (Data Carrier Detect) state transitions.
///
/// Asserts immediately when signal is present (zero latency).
/// Deasserts only after signal has been continuously absent for
/// `hold_samples` consecutive samples.
pub(crate) struct DcdTracker {
    active: bool,
    hold_remaining: usize,
    hold_samples: usize,
    muted: bool,
}

impl DcdTracker {
    /// Create a new tracker.
    ///
    /// `hold_time_ms` — minimum time signal must be absent before
    /// deasserting.  Converted to samples at `sample_rate`.
    pub fn new(hold_time_ms: f64, sample_rate: f32) -> Self {
        let hold_samples = ((hold_time_ms / 1000.0) * sample_rate as f64).round() as usize;
        Self {
            active: false,
            hold_remaining: 0,
            hold_samples,
            muted: false,
        }
    }

    /// Feed one sample's squelch decision.
    ///
    /// Returns `Some(true)` on assert edge, `Some(false)` on deassert
    /// edge, `None` if state unchanged.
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

    /// Current DCD state.
    #[cfg(test)]
    pub fn is_active(&self) -> bool {
        self.active
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Hold = 10 samples for easy arithmetic.
    fn tracker() -> DcdTracker {
        // 10 samples at 1000 Hz = 10ms hold; or equivalently,
        // hold_time_ms=10.0, sample_rate=1000.0 → 10 samples.
        DcdTracker::new(10.0, 1000.0)
    }

    #[test]
    fn cold_start_is_idle() {
        let t = tracker();
        assert!(!t.is_active());
    }

    #[test]
    fn assert_edge_on_first_true() {
        let mut t = tracker();
        assert_eq!(t.update(true), Some(true));
        assert!(t.is_active());
    }

    #[test]
    fn no_edge_while_still_active() {
        let mut t = tracker();
        assert_eq!(t.update(true), Some(true));
        // Subsequent trues produce no edge.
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

        // Partially drain hold (5 of 10 samples).
        for _ in 0..5 {
            assert_eq!(t.update(false), None);
        }

        // Signal returns — hold resets, DCD stays active.
        assert_eq!(t.update(true), None); // no edge, already active
        assert!(t.is_active());

        // Now need full 10 samples of silence again to deassert.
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

        // Alternate true/false — never stays false long enough.
        for _ in 0..100 {
            assert_eq!(t.update(false), None);
            // true during hold resets the counter.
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
        let mut t = tracker();

        // Assert.
        assert_eq!(t.update(true), Some(true));

        // Deassert after hold.
        for _ in 0..10 {
            t.update(false);
        }
        assert!(!t.is_active());

        // Reassert — should produce a new edge.
        assert_eq!(t.update(true), Some(true));
        assert!(t.is_active());
    }

    #[test]
    fn three_edges_delivered_on_dropout_and_reassert() {
        let mut t = tracker();

        // Edge 1: assert.
        assert_eq!(t.update(true), Some(true));

        // Edge 2: deassert after hold.
        for _ in 0..9 {
            t.update(false);
        }
        assert_eq!(t.update(false), Some(false));

        // Edge 3: reassert.
        assert_eq!(t.update(true), Some(true));

        // All three edges observed, none suppressed.
    }

    #[test]
    fn a_muted_receiver_does_not_hear_its_own_carrier() {
        let mut t = tracker();
        t.mute(true);
        for _ in 0..20 {
            assert_eq!(t.update(true), None);
        }
        t.mute(false);
        assert_eq!(t.update(false), None);
        assert!(!t.is_active());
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
