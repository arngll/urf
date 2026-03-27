//! Transmit window — the output-side analogue of [`recv_window`].
//!
//! Frames produced by state machine transitions are pushed into the
//! transmit window.  The link thread drains it after processing a
//! batch of events.  Suppression rules remove redundant S-frames at
//! push time:
//!
//! - I-frame with N(R) supersedes any queued RR with N(R) ≤ that value
//! - REJ supersedes any queued RR
//! - Later RR supersedes earlier RR
//! - RNR is never suppressed (flow control semantics)
//!
//! Design: [TLA+ model](docs/formal/ax25_outbox.tla)

use super::frame::Frame;

/// Transmit window: accumulates frames and suppresses redundant S-frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TransmitWindow {
    frames: Vec<Frame>,
}

impl TransmitWindow {
    /// Create an empty transmit window.
    pub(crate) fn new() -> Self {
        Self { frames: Vec::new() }
    }

    /// Push a frame, applying suppression rules based on its control field.
    ///
    /// This is the sole entry point — the dispatch is internal so the
    /// routing logic lives in one place and can't be called wrong.
    pub(crate) fn push(&mut self, frame: Frame) {
        use super::frame::{ControlField, SupervisoryKind};
        match &frame.control {
            ControlField::I { .. } => self.push_iframe(frame),
            ControlField::S { kind, .. } => match kind {
                SupervisoryKind::Rr => self.push_rr(frame),
                SupervisoryKind::Rej => self.push_rej(frame),
                SupervisoryKind::Rnr => self.push_rnr(frame),
                SupervisoryKind::Srej => self.push_srej(frame),
            },
            ControlField::U { .. } => self.push_unnumbered(frame),
        }
    }

    // -- Private dispatch targets --

    /// I-frame: removes any queued RR whose N(R) is subsumed.
    fn push_iframe(&mut self, frame: Frame) {
        let nr = iframe_nr(&frame);
        if let Some(nr) = nr {
            self.frames.retain(|f| !is_rr_subsumed_by(f, nr));
        }
        self.frames.push(frame);
    }

    /// RR: removes any earlier RR (later N(R) supersedes).
    fn push_rr(&mut self, frame: Frame) {
        self.frames.retain(|f| !is_rr(f));
        self.frames.push(frame);
    }

    /// REJ: removes any queued RR (REJ is more informative).
    fn push_rej(&mut self, frame: Frame) {
        self.frames.retain(|f| !is_rr(f));
        self.frames.push(frame);
    }

    /// SREJ: does not suppress RR — selective retransmit coexists
    /// with acknowledgments.
    fn push_srej(&mut self, frame: Frame) {
        self.frames.push(frame);
    }

    /// RNR: never suppressed, doesn't suppress others.
    fn push_rnr(&mut self, frame: Frame) {
        self.frames.push(frame);
    }

    /// U-frame: never suppressed.
    fn push_unnumbered(&mut self, frame: Frame) {
        self.frames.push(frame);
    }

    /// Drain all frames from the outbox for transmission.
    pub(crate) fn drain(&mut self) -> Vec<Frame> {
        std::mem::take(&mut self.frames)
    }

    /// Number of frames in the transmit window.
    #[allow(dead_code)] // Used in tests and future callers.
    pub(crate) fn len(&self) -> usize {
        self.frames.len()
    }

    /// True if the transmit window is empty.
    #[allow(dead_code)]
    pub(crate) fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Count of RR frames in the outbox.
    #[cfg(test)]
    fn rr_count(&self) -> usize {
        self.frames.iter().filter(|f| is_rr(f)).count()
    }
}

/// True if this frame is an RR supervisory frame.
fn is_rr(frame: &Frame) -> bool {
    matches!(
        frame.control,
        super::frame::ControlField::S {
            kind: super::frame::SupervisoryKind::Rr,
            ..
        }
    )
}

/// Extract the N(R) value from an I-frame's control field.
fn iframe_nr(frame: &Frame) -> Option<super::frame::Seq> {
    match frame.control {
        super::frame::ControlField::I { nr, .. } => Some(nr),
        _ => None,
    }
}

/// True if `frame` is an RR whose N(R) is subsumed by `nr`.
/// Subsumed means: rr.nr == nr, or rr.nr is in [va, nr] — i.e.,
/// the I-frame's ack covers everything the RR was acking.
///
/// Simplified: an RR with any N(R) is subsumed by an I-frame's N(R)
/// that is >= rr.nr (modular).  Since both N(R) values refer to the
/// same V(R) sequence space and N(R) only advances, a later N(R)
/// always subsumes an earlier one.
fn is_rr_subsumed_by(frame: &Frame, nr: super::frame::Seq) -> bool {
    match frame.control {
        super::frame::ControlField::S {
            kind: super::frame::SupervisoryKind::Rr,
            nr: rr_nr,
            ..
        } => {
            // The I-frame's N(R) subsumes if it acks at least as much.
            // distance_from gives modular distance: nr - rr_nr.
            // If rr_nr == nr, distance is 0 (equal, subsumed).
            // If rr_nr is "behind" nr, distance is small (subsumed).
            // If rr_nr is "ahead" of nr, distance is large (not subsumed).
            let distance = rr_nr.distance_from(nr);
            distance == 0 || distance >= nr.modulus().value() / 2
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ax25::frame::*;
    use crate::station;
    use proptest::prelude::*;

    fn test_id(call: &str) -> station::Id {
        station::Id::try_from(call).unwrap()
    }

    fn make_iframe(ns: u8, nr: u8) -> Frame {
        Frame::command_i(
            test_id("NJ7P"),
            test_id("N7LEM"),
            Seq::new(ns, Modulus::Mod8).unwrap(),
            Seq::new(nr, Modulus::Mod8).unwrap(),
            Poll::NoPoll,
            Pid::NoLayer3,
            b"data",
        )
    }

    fn make_rr(nr: u8) -> Frame {
        Frame::response_s(
            test_id("NJ7P"),
            test_id("N7LEM"),
            SupervisoryKind::Rr,
            Seq::new(nr, Modulus::Mod8).unwrap(),
            Final::NotFinal,
        )
    }

    fn make_rej(nr: u8) -> Frame {
        Frame::response_s(
            test_id("NJ7P"),
            test_id("N7LEM"),
            SupervisoryKind::Rej,
            Seq::new(nr, Modulus::Mod8).unwrap(),
            Final::NotFinal,
        )
    }

    fn make_rnr(nr: u8) -> Frame {
        Frame::response_s(
            test_id("NJ7P"),
            test_id("N7LEM"),
            SupervisoryKind::Rnr,
            Seq::new(nr, Modulus::Mod8).unwrap(),
            Final::NotFinal,
        )
    }

    // -- TLA+ AtMostOneRR --

    #[test]
    fn push_rr_replaces_earlier_rr() {
        let mut ob = TransmitWindow::new();
        ob.push(make_rr(1));
        ob.push(make_rr(3));

        assert_eq!(ob.rr_count(), 1, "AtMostOneRR");
        assert_eq!(ob.len(), 1);
    }

    // -- TLA+ NoSupersededRR (I-frame supersedes RR) --

    #[test]
    fn push_iframe_removes_subsumed_rr() {
        let mut ob = TransmitWindow::new();
        ob.push(make_rr(2));
        ob.push(make_iframe(0, 3));

        assert_eq!(ob.rr_count(), 0, "NoSupersededRR: I(nr=3) removes RR(2)");
        assert_eq!(ob.len(), 1); // only the I-frame
    }

    #[test]
    fn push_iframe_removes_equal_nr_rr() {
        let mut ob = TransmitWindow::new();
        ob.push(make_rr(3));
        ob.push(make_iframe(0, 3));

        assert_eq!(ob.rr_count(), 0, "I(nr=3) removes RR(3)");
    }

    #[test]
    fn push_iframe_keeps_rr_with_higher_nr() {
        let mut ob = TransmitWindow::new();
        ob.push(make_rr(5));
        ob.push(make_iframe(0, 3));

        assert_eq!(ob.rr_count(), 1, "I(nr=3) should NOT remove RR(5)");
        assert_eq!(ob.len(), 2);
    }

    // -- TLA+ REJ supersedes RR --

    #[test]
    fn push_rej_removes_rr() {
        let mut ob = TransmitWindow::new();
        ob.push(make_rr(2));
        ob.push(make_rej(0));

        assert_eq!(ob.rr_count(), 0, "REJ removes all RR");
        assert_eq!(ob.len(), 1); // only the REJ
    }

    // -- RNR never suppressed --

    #[test]
    fn rnr_not_suppressed_by_rr() {
        let mut ob = TransmitWindow::new();
        ob.push(make_rnr(2));
        ob.push(make_rr(3));

        assert_eq!(ob.len(), 2, "RNR preserved alongside RR");
    }

    #[test]
    fn rnr_not_suppressed_by_iframe() {
        let mut ob = TransmitWindow::new();
        ob.push(make_rnr(2));
        ob.push(make_iframe(0, 3));

        assert_eq!(ob.len(), 2, "RNR preserved alongside I-frame");
    }

    // -- Drain --

    #[test]
    fn drain_empties_outbox() {
        let mut ob = TransmitWindow::new();
        ob.push(make_rr(1));
        ob.push(make_iframe(0, 2));

        let frames = ob.drain();
        assert!(!frames.is_empty());
        assert!(ob.is_empty(), "outbox should be empty after drain");
    }

    #[test]
    fn drain_preserves_order() {
        let mut ob = TransmitWindow::new();
        ob.push(make_rnr(1));
        ob.push(make_iframe(0, 2));
        ob.push(make_rej(3));

        let frames = ob.drain();
        assert_eq!(frames.len(), 3);
        // RNR first, then I-frame, then REJ.
        assert!(matches!(
            frames[0].control,
            ControlField::S {
                kind: SupervisoryKind::Rnr,
                ..
            }
        ));
        assert!(matches!(frames[1].control, ControlField::I { .. }));
        assert!(matches!(
            frames[2].control,
            ControlField::S {
                kind: SupervisoryKind::Rej,
                ..
            }
        ));
    }

    // -- I-frame ordering preserved --

    #[test]
    fn multiple_iframes_all_kept() {
        let mut ob = TransmitWindow::new();
        ob.push(make_iframe(0, 1));
        ob.push(make_iframe(1, 1));
        ob.push(make_iframe(2, 1));

        assert_eq!(ob.len(), 3, "I-frames are never suppressed");
    }

    // -- Empty outbox --

    #[test]
    fn empty_outbox_drain_returns_empty() {
        let mut ob = TransmitWindow::new();
        assert!(ob.drain().is_empty());
        assert!(ob.is_empty());
    }

    // =========================================================================
    // Property-based tests — derived from TLA+ ax25_outbox.tla
    // =========================================================================

    /// TransmitWindow events matching TLA+ Next actions.
    #[derive(Debug, Clone)]
    enum TransmitWindowEvent {
        /// TLA+ SendData: push I-frame with piggybacked N(R).
        PushI(u8, u8), // (ns, nr)
        /// TLA+ ProduceRR: push standalone RR.
        PushRR(u8), // nr
        /// TLA+ ProduceREJ: push REJ.
        PushREJ(u8), // nr
        /// TLA+ ProduceRNR: push RNR.
        PushRNR(u8), // nr
        /// TLA+ DrainTransmitWindow: drain all frames.
        Drain,
    }

    fn outbox_event_strategy() -> impl Strategy<Value = TransmitWindowEvent> {
        prop_oneof![
            3 => (0u8..8, 0u8..8).prop_map(|(ns, nr)| TransmitWindowEvent::PushI(ns, nr)),
            2 => (0u8..8).prop_map(TransmitWindowEvent::PushRR),
            1 => (0u8..8).prop_map(TransmitWindowEvent::PushREJ),
            1 => (0u8..8).prop_map(TransmitWindowEvent::PushRNR),
            2 => Just(TransmitWindowEvent::Drain),
        ]
    }

    fn apply_outbox_event(ob: &mut TransmitWindow, event: &TransmitWindowEvent) {
        match event {
            TransmitWindowEvent::PushI(ns, nr) => ob.push(make_iframe(*ns, *nr)),
            TransmitWindowEvent::PushRR(nr) => ob.push(make_rr(*nr)),
            TransmitWindowEvent::PushREJ(nr) => ob.push(make_rej(*nr)),
            TransmitWindowEvent::PushRNR(nr) => ob.push(make_rnr(*nr)),
            TransmitWindowEvent::Drain => {
                ob.drain();
            }
        }
    }

    /// TLA+ AtMostOneRR: at most one RR in the outbox at any time.
    fn assert_at_most_one_rr(ob: &TransmitWindow) {
        assert!(
            ob.rr_count() <= 1,
            "AtMostOneRR: found {} RRs",
            ob.rr_count()
        );
    }

    /// TLA+ NoSupersededRR: no RR preceded by a later I-frame that
    /// subsumes its N(R).
    fn assert_no_superseded_rr(ob: &TransmitWindow) {
        for (i, fi) in ob.frames.iter().enumerate() {
            if !is_rr(fi) {
                continue;
            }
            for fj in ob.frames.iter().skip(i + 1) {
                if let Some(j_nr) = iframe_nr(fj) {
                    assert!(
                        !is_rr_subsumed_by(fi, j_nr),
                        "NoSupersededRR: RR at {i} subsumed by later I-frame"
                    );
                }
            }
        }
    }

    fn check_outbox_invariants(ob: &TransmitWindow) {
        assert_at_most_one_rr(ob);
        assert_no_superseded_rr(ob);
    }

    proptest! {
        /// Random outbox event sequences preserve TLA+ safety invariants.
        #[test]
        fn outbox_random_events_preserve_invariants(
            events in prop::collection::vec(outbox_event_strategy(), 1..30)
        ) {
            let mut ob = TransmitWindow::new();
            check_outbox_invariants(&ob);

            for event in &events {
                apply_outbox_event(&mut ob, event);
                check_outbox_invariants(&ob);
            }
        }

        /// Heavy RR/I-frame mix: tests the core suppression path.
        #[test]
        fn outbox_rr_iframe_suppression(
            events in prop::collection::vec(
                prop_oneof![
                    3 => (0u8..8, 0u8..8).prop_map(|(ns, nr)| TransmitWindowEvent::PushI(ns, nr)),
                    3 => (0u8..8).prop_map(TransmitWindowEvent::PushRR),
                    1 => Just(TransmitWindowEvent::Drain),
                ],
                1..20
            )
        ) {
            let mut ob = TransmitWindow::new();
            for event in &events {
                apply_outbox_event(&mut ob, event);
                check_outbox_invariants(&ob);
            }
        }

        /// REJ + RR interaction: REJ always removes RR.
        #[test]
        fn outbox_rej_removes_rr(
            pre_rrs in 1u8..5,
            rej_nr in 0u8..8,
        ) {
            let mut ob = TransmitWindow::new();
            // Push multiple RRs (each replaces the last).
            for i in 0..pre_rrs {
                ob.push(make_rr(i));
            }
            assert_eq!(ob.rr_count(), 1, "only last RR survives");

            // REJ removes the remaining RR.
            ob.push(make_rej(rej_nr));
            assert_eq!(ob.rr_count(), 0, "REJ must remove all RRs");
            check_outbox_invariants(&ob);
        }

        /// RNR is never suppressed regardless of other events.
        #[test]
        fn outbox_rnr_never_suppressed(
            events in prop::collection::vec(outbox_event_strategy(), 1..20),
            rnr_nr in 0u8..8,
        ) {
            let mut ob = TransmitWindow::new();
            ob.push(make_rnr(rnr_nr));
            let _initial_len = ob.len();

            for event in &events {
                match event {
                    TransmitWindowEvent::Drain => { ob.drain(); return Ok(()); }
                    _ => apply_outbox_event(&mut ob, event),
                }
                // RNR should still be present (unless drained).
                let rnr_count = ob.frames.iter().filter(|f| matches!(
                    f.control,
                    ControlField::S { kind: SupervisoryKind::Rnr, .. }
                )).count();
                assert!(rnr_count >= 1, "RNR must survive all non-drain events");
            }
        }
    }
}
