// SPDX-License-Identifier: ISC

use std::time::Duration;

use super::*;
use crate::tests::fixtures::{local, mod8, remote, remote_to_local};
use proptest::prelude::*;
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

// =========================================================================
// Ring buffer tests
// =========================================================================

#[test]
fn send_advances_vs() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    assert_eq!(tw.vs(), mod8(0));
    tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"a")).unwrap();
    assert_eq!(tw.vs(), mod8(1));
    assert_eq!(tw.va(), mod8(0));
    assert_eq!(tw.outstanding(), 1);
}

#[test]
fn send_full_window_rejected() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(2).unwrap(), Modulus::Mod8);
    tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"a")).unwrap();
    tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"b")).unwrap();
    assert!(tw.is_full());
    let err = tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"c"));
    assert!(err.is_err());
    assert_eq!(tw.outstanding(), 2);
}

#[test]
fn acknowledge_advances_va() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"a")).unwrap();
    tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"b")).unwrap();
    tw.acknowledge_up_to(mod8(1));
    assert_eq!(tw.va(), mod8(1));
    assert_eq!(tw.outstanding(), 1);
}

#[test]
fn a_piece_sent_again_is_remembered_until_an_enquiry_or_its_acknowledgment() {
    let enquiry = Frame::command_s(remote(), local(), SupervisoryKind::Rr, mod8(0), Poll::Poll);
    let mut tw = TransmitWindow::new(NonZeroU8::new(7).unwrap(), Modulus::Mod8);
    let send = |tw: &mut TransmitWindow, pieces: u8| {
        for _ in 0..pieces {
            tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"a")).unwrap();
        }
    };
    let remembered = |tw: &TransmitWindow| {
        (0..8).filter(|&n| tw.sent_since_enquiry(mod8(n))).collect::<Vec<_>>()
    };
    send(&mut tw, 4);
    for ns in [1, 3, 5] {
        tw.retransmit_one(local(), remote(), mod8(0), mod8(ns));
    }
    assert_eq!(remembered(&tw), [1, 3]);

    tw.acknowledge_up_to(mod8(2));
    assert_eq!(remembered(&tw), [3]);
    tw.acknowledge_up_to(mod8(4));
    send(&mut tw, 7);
    assert_eq!(tw.vs(), mod8(3));
    assert_eq!(remembered(&tw), Vec::<u8>::new());

    tw.retransmit_one(local(), remote(), mod8(0), mod8(6));
    assert_eq!(remembered(&tw), [6]);
    tw.enquire(enquiry);
    assert_eq!(remembered(&tw), Vec::<u8>::new());
}

#[test]
fn acknowledge_all_clears_window() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"a")).unwrap();
    tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"b")).unwrap();
    tw.acknowledge_up_to(mod8(2));
    assert_eq!(tw.outstanding(), 0);
    assert!(!tw.is_full());
}

#[test]
fn send_after_ack_reuses_slots() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(2).unwrap(), Modulus::Mod8);
    tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"a")).unwrap();
    tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"b")).unwrap();
    assert!(tw.is_full());
    tw.acknowledge_up_to(mod8(1));
    // Slot freed — can send again.
    tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"c")).unwrap();
    assert_eq!(tw.outstanding(), 2);
    assert_eq!(tw.vs(), mod8(3));
    assert_eq!(tw.va(), mod8(1));
}

#[test]
fn retransmit_from_re_queues_to_outbox() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"a")).unwrap();
    tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"b")).unwrap();
    tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"c")).unwrap();
    // Drain initial I-frames.
    tw.take_frames();

    // REJ from nr=1: retransmit frames 1 and 2.
    tw.retransmit_from(local(), remote(), mod8(0), mod8(1));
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
    tw.send(local(), remote(), mod8(0), Pid::NetRom, Bytes::from_static(b"circuit")).unwrap();
    tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"text")).unwrap();
    tw.take_frames();

    // REJ from N(R) 0: both go again, each as it was sent.
    tw.retransmit_from(local(), remote(), mod8(0), mod8(0));
    let frames = tw.take_frames();
    assert_eq!(
        frames.iter().map(|f| (f.pid(), f.info().clone())).collect::<std::vec::Vec<_>>(),
        std::vec![
            (Some(Pid::NetRom), Bytes::from_static(b"circuit")),
            (Some(Pid::NoLayer3), Bytes::from_static(b"text")),
        ]
    );

    // And the one frame SREJ asks for.
    tw.retransmit_one(local(), remote(), mod8(0), mod8(0));
    let frames = tw.take_frames();
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].pid(), Some(Pid::NetRom));
    assert_eq!(*frames[0].info(), Bytes::from_static(b"circuit"));
}

#[test]
fn retransmit_one_re_queues_single_frame() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"a")).unwrap();
    tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"b")).unwrap();
    tw.take_frames();

    tw.retransmit_one(local(), remote(), mod8(0), mod8(1));
    let frames = tw.take_frames();
    assert_eq!(frames.len(), 1);
}

#[test]
fn wrapping_send_and_ack() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    // Fill to seq 7, ack to 6.
    for _ in 0..4 {
        tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"x")).unwrap();
    }
    tw.acknowledge_up_to(mod8(4));
    for _ in 0..4 {
        tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"y")).unwrap();
    }
    tw.acknowledge_up_to(mod8(0)); // wrapped!
    assert_eq!(tw.va(), mod8(0));
    assert_eq!(tw.vs(), mod8(0));
    assert_eq!(tw.outstanding(), 0);
}

// =========================================================================
// Outbox suppression tests (same as before)
// =========================================================================

#[test]
fn push_rr_replaces_earlier_rr() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(remote_to_local::s_response(SupervisoryKind::Rr, 1, Final::NotFinal));
    tw.push(remote_to_local::s_response(SupervisoryKind::Rr, 3, Final::NotFinal));
    assert_eq!(tw.rr_count(), 1);
    assert_eq!(tw.outbox_len(), 1);
}

#[test]
fn push_iframe_removes_subsumed_rr() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(remote_to_local::s_response(SupervisoryKind::Rr, 2, Final::NotFinal));
    tw.push(remote_to_local::i_command(0, 3, b"data"));
    assert_eq!(tw.rr_count(), 0);
    assert_eq!(tw.outbox_len(), 1);
}

#[test]
fn a_later_rr_leaves_a_poll_answer_queued() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(remote_to_local::s_response(SupervisoryKind::Rr, 1, Final::Final));
    tw.push(remote_to_local::s_response(SupervisoryKind::Rr, 2, Final::NotFinal));
    assert_eq!(
        tw.take_frames(),
        vec![
            remote_to_local::s_response(SupervisoryKind::Rr, 1, Final::Final),
            remote_to_local::s_response(SupervisoryKind::Rr, 2, Final::NotFinal)
        ]
    );
}

#[test]
fn a_rej_leaves_a_poll_answer_queued() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(remote_to_local::s_response(SupervisoryKind::Rr, 1, Final::Final));
    tw.push(remote_to_local::s_response(SupervisoryKind::Rej, 1, Final::NotFinal));
    assert_eq!(
        tw.take_frames(),
        vec![
            remote_to_local::s_response(SupervisoryKind::Rr, 1, Final::Final),
            remote_to_local::s_response(SupervisoryKind::Rej, 1, Final::NotFinal)
        ]
    );
}

#[test]
fn push_rej_removes_rr() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(remote_to_local::s_response(SupervisoryKind::Rr, 2, Final::NotFinal));
    tw.push(remote_to_local::s_response(SupervisoryKind::Rej, 0, Final::NotFinal));
    assert_eq!(tw.rr_count(), 0);
}

#[test]
fn rnr_not_suppressed() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(remote_to_local::s_response(SupervisoryKind::Rnr, 2, Final::NotFinal));
    tw.push(remote_to_local::s_response(SupervisoryKind::Rr, 3, Final::NotFinal));
    assert_eq!(tw.outbox_len(), 2);
}

#[test]
fn send_iframe_suppresses_queued_rr() {
    // Integration: send() pushes an I-frame with piggybacked N(R).
    // If an RR is already queued with lower N(R), it should be suppressed.
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(remote_to_local::s_response(SupervisoryKind::Rr, 1, Final::NotFinal));
    tw.send(local(), remote(), mod8(2), Pid::NoLayer3, Bytes::from_static(b"data")).unwrap();
    // The RR(1) should be suppressed by the I-frame's N(R)=2.
    assert_eq!(tw.rr_count(), 0);
}

#[test]
fn retransmit_suppresses_subsumed_rr() {
    // REJ retransmit re-queues I-frames.  If the I-frame's piggybacked
    // N(R) subsumes a queued RR's N(R), the RR is suppressed.
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"a")).unwrap();
    tw.take_frames();

    // RR with N(R)=0 — retransmit with vr=2 produces I-frame with N(R)=2,
    // which subsumes RR(0).
    tw.push(remote_to_local::s_response(SupervisoryKind::Rr, 0, Final::NotFinal));
    tw.retransmit_from(local(), remote(), mod8(2), mod8(0));
    assert_eq!(tw.rr_count(), 0, "I-frame N(R)=2 should subsume RR(0)");
}

#[test]
fn drain_empties_outbox() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(remote_to_local::s_response(SupervisoryKind::Rr, 1, Final::NotFinal));
    let frames = tw.take_frames();
    assert_eq!(frames.len(), 1);
    assert!(tw.take_frames().is_empty());
}

/// An I-frame supersedes a queued RR that names the same N(R).
#[test]
fn an_iframe_supersedes_an_rr_naming_the_same_nr() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(remote_to_local::s_response(SupervisoryKind::Rr, 2, Final::NotFinal));
    tw.push(remote_to_local::i_command(0, 2, b"data"));
    assert_eq!(tw.take_frames(), std::vec![remote_to_local::i_command(0, 2, b"data")]);
}

/// An I-frame supersedes a queued RR however far that RR's N(R) lags
/// its own.  Every queued RR was V(R) when it was pushed, and V(R) only
/// advances while the outbox holds anything, so under a DAMA hold an RR
/// can lag the I-frame's N(R) by more than half the modulus and still
/// acknowledge less (ukza-831.96).
#[test]
fn an_iframe_supersedes_an_rr_lagging_by_more_than_half_the_modulus() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(remote_to_local::s_response(SupervisoryKind::Rr, 0, Final::NotFinal));
    tw.push(remote_to_local::i_command(0, 5, b"data"));
    assert_eq!(tw.take_frames(), std::vec![remote_to_local::i_command(0, 5, b"data")]);
}

/// An RR with F set answers a poll, which an I-frame does not, so it
/// stays queued ahead of the I-frame.
#[test]
fn an_iframe_leaves_a_poll_answer_queued() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(remote_to_local::s_response(SupervisoryKind::Rr, 1, Final::Final));
    tw.push(remote_to_local::i_command(0, 1, b"data"));
    assert_eq!(
        tw.take_frames(),
        std::vec![
            remote_to_local::s_response(SupervisoryKind::Rr, 1, Final::Final),
            remote_to_local::i_command(0, 1, b"data")
        ]
    );
}

#[test]
fn an_enquiry_stays_queued_behind_an_rr_a_rej_or_an_iframe() {
    for later in [
        remote_to_local::s_response(SupervisoryKind::Rr, 1, Final::NotFinal),
        remote_to_local::s_response(SupervisoryKind::Rej, 1, Final::NotFinal),
        remote_to_local::i_command(0, 1, b"data"),
    ] {
        let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
        tw.push(remote_to_local::s_command(SupervisoryKind::Rr, 1, Poll::Poll));
        tw.push(later.clone());
        assert_eq!(
            tw.take_frames(),
            std::vec![remote_to_local::s_command(SupervisoryKind::Rr, 1, Poll::Poll), later]
        );
    }
}

/// A window holds only what waits to go out.
#[test]
fn a_window_holds_only_what_waits() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    assert!(!tw.holding());
    tw.push(remote_to_local::s_response(SupervisoryKind::Rr, 1, Final::NotFinal));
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
    tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"a")).unwrap();
    assert_eq!(tw.take_frames().len(), 1);
    assert!(!tw.untouched(), "one frame outstanding");
    tw.acknowledge_up_to(mod8(1));
    assert!(!tw.untouched(), "V(A) is 1");
}

/// A window with a frame waiting to go out is not untouched.
#[test]
fn a_window_with_a_frame_waiting_is_not_untouched() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.push(remote_to_local::s_response(SupervisoryKind::Rr, 0, Final::NotFinal));
    assert!(!tw.untouched());
}

/// Guarding a frame lifetime, a window is full once the frames
/// outstanding, the window and those acknowledged reach the modulus.
#[test]
fn a_guarded_window_counts_what_was_acknowledged() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    tw.guard_lifetime(LIFETIME);
    for _ in 0..4 {
        tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"a")).unwrap();
    }
    tw.acknowledge_up_to(mod8(1));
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
            let _ = tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"x"));
        }
        TxEvent::Ack(nr) => {
            if let Some(nr_seq) = Seq::new(*nr, Modulus::Mod8)
                && nr_seq.in_window(tw.va(), tw.vs())
                && nr_seq != tw.va()
            {
                tw.acknowledge_up_to(nr_seq);
            }
        }
        TxEvent::PushRR(nr) => {
            tw.push(remote_to_local::s_response(SupervisoryKind::Rr, *nr, Final::NotFinal))
        }
        TxEvent::PushREJ(nr) => {
            tw.push(remote_to_local::s_response(SupervisoryKind::Rej, *nr, Final::NotFinal))
        }
        TxEvent::PushRNR(nr) => {
            tw.push(remote_to_local::s_response(SupervisoryKind::Rnr, *nr, Final::NotFinal))
        }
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
            let _ = tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"x"));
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

#[test]
fn a_piece_is_counted_as_sent_again_each_time_it_leaves_after_the_first() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    let send = |tw: &mut TransmitWindow| {
        tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"a")).unwrap();
    };
    (0..3).for_each(|_| send(&mut tw));
    tw.take_frames();
    assert_eq!(tw.take_sent_again(), 0);

    tw.retransmit_from(local(), remote(), mod8(0), mod8(1));
    assert_eq!(tw.take_sent_again(), 0, "queued, and not gone yet");
    tw.take_frames();
    assert_eq!(tw.take_sent_again(), 2);
    assert_eq!(tw.take_sent_again(), 0, "counted once");

    tw.retransmit_one(local(), remote(), mod8(0), mod8(2));
    send(&mut tw);
    tw.take_frames();
    assert_eq!(tw.take_sent_again(), 1, "the fourth piece is new");
}

#[test]
fn a_dama_turn_sends_again_only_what_has_gone_before() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    let send = |tw: &mut TransmitWindow| {
        tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"a")).unwrap();
    };
    send(&mut tw);
    let _turn = tw.turn(local(), remote(), mod8(0));
    assert_eq!(tw.take_sent_again(), 0);
    send(&mut tw);
    let (turn, again) = tw.turn(local(), remote(), mod8(0));
    assert_eq!((turn.len(), again, tw.take_sent_again()), (2, 1, 1));
}

#[test]
fn counting_goes_on_past_the_modulus() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(1).unwrap(), Modulus::Mod8);
    for ns in 0..10u8 {
        tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"a")).unwrap();
        tw.take_frames();
        assert_eq!(tw.take_sent_again(), 0);
        tw.acknowledge_up_to(mod8((ns + 1) % 8));
    }
}

#[test]
fn what_is_sent_again_is_counted_across_the_wrap() {
    let mut tw = TransmitWindow::new(NonZeroU8::new(4).unwrap(), Modulus::Mod8);
    let send = |tw: &mut TransmitWindow| {
        tw.send(local(), remote(), mod8(0), Pid::NoLayer3, Bytes::from_static(b"a")).unwrap();
        tw.take_frames();
    };
    for ns in 0..6 {
        send(&mut tw);
        tw.acknowledge_up_to(mod8(ns + 1));
    }
    (0..3).for_each(|_| send(&mut tw));
    assert_eq!((tw.vs(), tw.take_sent_again()), (mod8(1), 0));
    tw.retransmit_from(local(), remote(), mod8(0), mod8(6));
    tw.take_frames();
    assert_eq!(tw.take_sent_again(), 3);
}
