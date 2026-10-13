// SPDX-License-Identifier: ISC

use std::time::Duration;

use super::*;
use crate::ax25::frame::*;
use proptest::prelude::*;
use urf::types::station;
use urf_protocol::ax25::ControlField;

const LIFETIME: Duration = Duration::from_secs(30);

impl TransmitWindow {
    /// N(S) for the pending frame at the given index from V(A).
    pub(crate) fn pending_ns(&self, index: usize) -> Seq {
        self.unacked.va().advance(index as u8)
    }

    /// Read the pending data at the given index from V(A).
    pub(crate) fn pending_data(&self, index: usize) -> Option<&Bytes> {
        self.unacked.held().nth(index).map(|(_, (_, data))| data)
    }

    /// Window capacity.
    pub(crate) fn capacity(&self) -> usize {
        usize::from(self.unacked.at_once().get())
    }

    fn rr_count(&self) -> usize {
        self.outbox.iter().filter(|f| is_plain_rr(f)).count()
    }

    fn outbox_len(&self) -> usize {
        self.outbox.len()
    }
}

fn test_id(call: &str) -> station::Id {
    station::Id::try_from(call).unwrap()
}

fn seq(v: u8) -> Seq {
    Seq::new(v, Modulus::Mod8).unwrap()
}

fn local() -> station::Id {
    test_id("NJ7P")
}
fn remote() -> station::Id {
    test_id("N7LEM")
}

fn make_rr(nr: u8) -> Frame {
    Frame::response_s(
        test_id("NJ7P"),
        test_id("N7LEM"),
        SupervisoryKind::Rr,
        seq(nr),
        Final::NotFinal,
    )
}

/// An RR answering a poll: F set.
fn make_rr_final(nr: u8) -> Frame {
    Frame::response_s(
        test_id("NJ7P"),
        test_id("N7LEM"),
        SupervisoryKind::Rr,
        seq(nr),
        Final::Final,
    )
}

fn make_rej(nr: u8) -> Frame {
    Frame::response_s(
        test_id("NJ7P"),
        test_id("N7LEM"),
        SupervisoryKind::Rej,
        seq(nr),
        Final::NotFinal,
    )
}

fn make_rnr(nr: u8) -> Frame {
    Frame::response_s(
        test_id("NJ7P"),
        test_id("N7LEM"),
        SupervisoryKind::Rnr,
        seq(nr),
        Final::NotFinal,
    )
}

fn make_iframe(ns: u8, nr: u8) -> Frame {
    Frame::command_i(
        test_id("NJ7P"),
        test_id("N7LEM"),
        seq(ns),
        seq(nr),
        Poll::NoPoll,
        Pid::NoLayer3,
        Bytes::from_static(b"data"),
    )
}

// =========================================================================
// Ring buffer tests
// =========================================================================

#[test]
fn send_advances_vs() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    assert_eq!(tw.vs(), seq(0));
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"a"),
    )
    .unwrap();
    assert_eq!(tw.vs(), seq(1));
    assert_eq!(tw.va(), seq(0));
    assert_eq!(tw.outstanding(), 1);
}

#[test]
fn send_full_window_rejected() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(2).unwrap(), Modulus::Mod8);
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"a"),
    )
    .unwrap();
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"b"),
    )
    .unwrap();
    assert!(tw.is_full());
    let err = tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"c"),
    );
    assert!(err.is_err());
    assert_eq!(tw.outstanding(), 2);
}

#[test]
fn acknowledge_advances_va() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"a"),
    )
    .unwrap();
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"b"),
    )
    .unwrap();
    tw.acknowledge_up_to(seq(1));
    assert_eq!(tw.va(), seq(1));
    assert_eq!(tw.outstanding(), 1);
}

#[test]
fn acknowledge_all_clears_window() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"a"),
    )
    .unwrap();
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"b"),
    )
    .unwrap();
    tw.acknowledge_up_to(seq(2));
    assert_eq!(tw.outstanding(), 0);
    assert!(!tw.is_full());
}

#[test]
fn send_after_ack_reuses_slots() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(2).unwrap(), Modulus::Mod8);
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"a"),
    )
    .unwrap();
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"b"),
    )
    .unwrap();
    assert!(tw.is_full());
    tw.acknowledge_up_to(seq(1));
    // Slot freed — can send again.
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"c"),
    )
    .unwrap();
    assert_eq!(tw.outstanding(), 2);
    assert_eq!(tw.vs(), seq(3));
    assert_eq!(tw.va(), seq(1));
}

#[test]
fn retransmit_from_re_queues_to_outbox() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"a"),
    )
    .unwrap();
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"b"),
    )
    .unwrap();
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"c"),
    )
    .unwrap();
    // Drain initial I-frames.
    tw.take_frames();

    // REJ from nr=1: retransmit frames 1 and 2.
    tw.retransmit_from(local(), remote(), seq(0), seq(1));
    let frames = tw.take_frames();
    assert_eq!(frames.len(), 2);
    // Both are I-frames.
    assert!(matches!(frames[0].control(), ControlField::I { .. }));
    assert!(matches!(frames[1].control(), ControlField::I { .. }));
}

#[test]
fn a_frame_sent_again_keeps_the_pid_it_was_sent_with() {
    // NET/ROM rides on PID 0xCF and text on 0xF0, and one link
    // has both on it at once.  A frame sent again is the same
    // frame: were the retransmission to write 0xF0 over 0xCF, a
    // neighbor's circuit traffic would arrive at the far end's
    // text service instead of its router.
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NetRom,
        Bytes::from_static(b"circuit"),
    )
    .unwrap();
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"text"),
    )
    .unwrap();
    tw.take_frames();

    // REJ from N(R) 0: both go again, each as it was sent.
    tw.retransmit_from(local(), remote(), seq(0), seq(0));
    let frames = tw.take_frames();
    assert_eq!(
        frames
            .iter()
            .map(|f| (f.pid(), f.info().clone()))
            .collect::<std::vec::Vec<_>>(),
        std::vec![
            (Some(Pid::NetRom), Bytes::from_static(b"circuit")),
            (Some(Pid::NoLayer3), Bytes::from_static(b"text")),
        ]
    );

    // And the one frame SREJ asks for.
    tw.retransmit_one(local(), remote(), seq(0), seq(0));
    let frames = tw.take_frames();
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].pid(), Some(Pid::NetRom));
    assert_eq!(*frames[0].info(), Bytes::from_static(b"circuit"));
}

#[test]
fn retransmit_one_re_queues_single_frame() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"a"),
    )
    .unwrap();
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"b"),
    )
    .unwrap();
    tw.take_frames();

    tw.retransmit_one(local(), remote(), seq(0), seq(1));
    let frames = tw.take_frames();
    assert_eq!(frames.len(), 1);
}

#[test]
fn wrapping_send_and_ack() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    // Fill to seq 7, ack to 6.
    for _ in 0..4 {
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"x"),
        )
        .unwrap();
    }
    tw.acknowledge_up_to(seq(4));
    for _ in 0..4 {
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"y"),
        )
        .unwrap();
    }
    tw.acknowledge_up_to(seq(0)); // wrapped!
    assert_eq!(tw.va(), seq(0));
    assert_eq!(tw.vs(), seq(0));
    assert_eq!(tw.outstanding(), 0);
}

// =========================================================================
// Outbox suppression tests (same as before)
// =========================================================================

#[test]
fn push_rr_replaces_earlier_rr() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(make_rr(1));
    tw.push(make_rr(3));
    assert_eq!(tw.rr_count(), 1);
    assert_eq!(tw.outbox_len(), 1);
}

#[test]
fn push_iframe_removes_subsumed_rr() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(make_rr(2));
    tw.push(make_iframe(0, 3));
    assert_eq!(tw.rr_count(), 0);
    assert_eq!(tw.outbox_len(), 1);
}

#[test]
fn a_later_rr_leaves_a_poll_answer_queued() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(make_rr_final(1));
    tw.push(make_rr(2));
    assert_eq!(tw.take_frames(), vec![make_rr_final(1), make_rr(2)]);
}

#[test]
fn a_rej_leaves_a_poll_answer_queued() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(make_rr_final(1));
    tw.push(make_rej(1));
    assert_eq!(tw.take_frames(), vec![make_rr_final(1), make_rej(1)]);
}

#[test]
fn push_rej_removes_rr() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(make_rr(2));
    tw.push(make_rej(0));
    assert_eq!(tw.rr_count(), 0);
}

#[test]
fn rnr_not_suppressed() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(make_rnr(2));
    tw.push(make_rr(3));
    assert_eq!(tw.outbox_len(), 2);
}

#[test]
fn send_iframe_suppresses_queued_rr() {
    // Integration: send() pushes an I-frame with piggybacked N(R).
    // If an RR is already queued with lower N(R), it should be suppressed.
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(make_rr(1));
    tw.send(
        local(),
        remote(),
        seq(2),
        Pid::NoLayer3,
        Bytes::from_static(b"data"),
    )
    .unwrap();
    // The RR(1) should be suppressed by the I-frame's N(R)=2.
    assert_eq!(tw.rr_count(), 0);
}

#[test]
fn retransmit_suppresses_subsumed_rr() {
    // REJ retransmit re-queues I-frames.  If the I-frame's piggybacked
    // N(R) subsumes a queued RR's N(R), the RR is suppressed.
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"a"),
    )
    .unwrap();
    tw.take_frames();

    // RR with N(R)=0 — retransmit with vr=2 produces I-frame with N(R)=2,
    // which subsumes RR(0).
    tw.push(make_rr(0));
    tw.retransmit_from(local(), remote(), seq(2), seq(0));
    assert_eq!(tw.rr_count(), 0, "I-frame N(R)=2 should subsume RR(0)");
}

#[test]
fn drain_empties_outbox() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(make_rr(1));
    let frames = tw.take_frames();
    assert_eq!(frames.len(), 1);
    assert!(tw.take_frames().is_empty());
}

/// An I-frame supersedes a queued RR that names the same N(R).
#[test]
fn an_iframe_supersedes_an_rr_naming_the_same_nr() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(make_rr(2));
    tw.push(make_iframe(0, 2));
    assert_eq!(tw.take_frames(), std::vec![make_iframe(0, 2)]);
}

/// An I-frame supersedes a queued RR however far that RR's N(R) lags
/// its own.  Every queued RR was V(R) when it was pushed, and V(R) only
/// advances while the outbox holds anything, so under a DAMA hold an RR
/// can lag the I-frame's N(R) by more than half the modulus and still
/// acknowledge less (ukza-831.96).
#[test]
fn an_iframe_supersedes_an_rr_lagging_by_more_than_half_the_modulus() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(make_rr(0));
    tw.push(make_iframe(0, 5));
    assert_eq!(tw.take_frames(), std::vec![make_iframe(0, 5)]);
}

/// An RR with F set answers a poll, which an I-frame does not, so it
/// stays queued ahead of the I-frame.
#[test]
fn an_iframe_leaves_a_poll_answer_queued() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(make_rr_final(1));
    tw.push(make_iframe(0, 1));
    assert_eq!(
        tw.take_frames(),
        std::vec![make_rr_final(1), make_iframe(0, 1)]
    );
}

fn make_enquiry(nr: u8) -> Frame {
    Frame::command_s(
        test_id("NJ7P"),
        test_id("N7LEM"),
        SupervisoryKind::Rr,
        seq(nr),
        Poll::Poll,
    )
}

#[test]
fn an_enquiry_stays_queued_behind_an_rr_a_rej_or_an_iframe() {
    for later in [make_rr(1), make_rej(1), make_iframe(0, 1)] {
        let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
        tw.push(make_enquiry(1));
        tw.push(later.clone());
        assert_eq!(tw.take_frames(), std::vec![make_enquiry(1), later]);
    }
}

/// A window holds only what waits to go out.
#[test]
fn a_window_holds_only_what_waits() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    assert!(!tw.holding());
    tw.push(make_rr(1));
    assert!(tw.holding());
    tw.take_frames();
    assert!(!tw.holding());
}

// =========================================================================
// Untouched: what a new window may replace without loss
// =========================================================================

/// A new window is untouched.
#[test]
fn a_new_window_is_untouched() {
    let tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    assert!(tw.untouched());
}

/// A window that has sent is not untouched, outstanding or acknowledged.
#[test]
fn a_window_that_has_sent_is_not_untouched() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.send(
        local(),
        remote(),
        seq(0),
        Pid::NoLayer3,
        Bytes::from_static(b"a"),
    )
    .unwrap();
    assert_eq!(tw.take_frames().len(), 1);
    assert!(!tw.untouched(), "one frame outstanding");
    tw.acknowledge_up_to(seq(1));
    assert!(!tw.untouched(), "V(A) is 1");
}

/// A window with a frame waiting to go out is not untouched.
#[test]
fn a_window_with_a_frame_waiting_is_not_untouched() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(make_rr(0));
    assert!(!tw.untouched());
}

/// Guarding a frame lifetime, a window is full once the frames
/// outstanding, the window and those acknowledged reach the modulus.
#[test]
fn a_guarded_window_counts_what_was_acknowledged() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.guard_lifetime(LIFETIME);
    for _ in 0..4 {
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"a"),
        )
        .unwrap();
    }
    tw.acknowledge_up_to(seq(1));
    assert_eq!(tw.outstanding(), 3);
    assert!(tw.is_full(), "3 + 4 + 1 reaches 8");
}

#[test]
fn an_unguarded_window_keeps_no_lifetime() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    assert_eq!(tw.turn_lifetime_epoch(), None);
    assert_eq!(tw.answered(UnnumberedKind::Sabm), None);
    assert_eq!(tw.start_lifetime(), None);
    assert!(!tw.repeats(UnnumberedKind::Sabm));
}

#[test]
fn a_guarded_window_gives_the_lifetime_its_timer_runs_for() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.guard_lifetime(LIFETIME);
    assert_eq!(tw.answered(UnnumberedKind::Sabm), Some(LIFETIME));
    assert_eq!(tw.start_lifetime(), None);
    assert_eq!(tw.turn_lifetime_epoch(), Some(LIFETIME));
    assert_eq!(tw.turn_lifetime_epoch(), None);
    assert_eq!(tw.start_lifetime(), Some(LIFETIME));
    assert_eq!(tw.start_lifetime(), None);
}

// =========================================================================
// Property-based tests
// =========================================================================

#[derive(Debug, Clone)]
enum TxEvent {
    Send,
    Ack(u8),
    PushRR(u8),
    PushREJ(u8),
    PushRNR(u8),
    Drain,
}

fn tx_event_strategy() -> impl Strategy<Value = TxEvent> {
    prop_oneof![
        3 => Just(TxEvent::Send),
        2 => (0u8..8).prop_map(TxEvent::Ack),
        2 => (0u8..8).prop_map(TxEvent::PushRR),
        1 => (0u8..8).prop_map(TxEvent::PushREJ),
        1 => (0u8..8).prop_map(TxEvent::PushRNR),
        2 => Just(TxEvent::Drain),
    ]
}

fn apply_tx_event(tw: &mut TransmitWindow, event: &TxEvent) {
    match event {
        TxEvent::Send => {
            let _ = tw.send(
                local(),
                remote(),
                seq(0),
                Pid::NoLayer3,
                Bytes::from_static(b"x"),
            );
        }
        TxEvent::Ack(nr) => {
            if let Some(nr_seq) = Seq::new(*nr, Modulus::Mod8)
                && nr_seq.in_window(tw.va(), tw.vs())
                && nr_seq != tw.va()
            {
                tw.acknowledge_up_to(nr_seq);
            }
        }
        TxEvent::PushRR(nr) => tw.push(make_rr(*nr)),
        TxEvent::PushREJ(nr) => tw.push(make_rej(*nr)),
        TxEvent::PushRNR(nr) => tw.push(make_rnr(*nr)),
        TxEvent::Drain => {
            tw.take_frames();
        }
    }
}

fn check_tx_invariants(tw: &TransmitWindow) {
    // SendWindowBounded.
    assert!(
        tw.outstanding() as usize <= tw.capacity(),
        "SendWindowBounded: outstanding={} capacity={}",
        tw.outstanding(),
        tw.capacity()
    );
    // AtMostOneRR.
    assert!(tw.rr_count() <= 1, "AtMostOneRR: {}", tw.rr_count());
}

proptest! {
    #[test]
    fn tx_window_random_events(
        events in prop::collection::vec(tx_event_strategy(), 1..30)
    ) {
        let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
        check_tx_invariants(&tw);
        for event in &events {
            apply_tx_event(&mut tw, event);
            check_tx_invariants(&tw);
        }
    }

    #[test]
    fn send_ack_cycle(
        send_count in 1u8..5,
        ack_count in 0u8..5,
    ) {
        let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
        for _ in 0..send_count {
            let _ = tw.send(local(), remote(), seq(0), Pid::NoLayer3, Bytes::from_static(b"x"));
        }
        let nr = ack_count.min(tw.vs().value());
        if let Some(nr_seq) = Seq::new(nr, Modulus::Mod8)
            && nr_seq.in_window(tw.va(), tw.vs())
            && nr_seq != tw.va()
        {
            tw.acknowledge_up_to(nr_seq);
        }
        check_tx_invariants(&tw);
        assert_eq!(
            tw.outstanding() as usize,
            tw.vs().distance_from(tw.va()) as usize,
            "PendingMatchesOutstanding"
        );
    }
}
