//! Property-based tests for the AX.25 connected-mode state machine.
//!
//! Each invariant corresponds to a safety property in the TLA+ model
//! (`docs/formal/ax25_connected.tla`).  Random event sequences exercise
//! the state machine and check invariants after every transition.

#![cfg(test)]

use bytes::Bytes;
use proptest::prelude::*;

use super::frame::{Frame, Modulus, Seq, SupervisoryKind};
use super::state::{Connected, LinkContext, NegotiatedParams, RejectMode, WindowSize};
use super::{Final, Pid, Poll};
use crate::station;

fn test_id(call: &str) -> station::Id {
    station::Id::try_from(call).unwrap()
}

fn default_connected() -> Connected {
    Connected::initial(
        Modulus::Mod8,
        RejectMode::Rej,
        WindowSize::new(4, Modulus::Mod8).unwrap(),
    )
}

fn test_ctx() -> LinkContext {
    LinkContext::new(
        test_id("NJ7P"),
        test_id("N7LEM"),
        NegotiatedParams::v2_0_defaults(),
        1200,
    )
}

// =========================================================================
// Events — mirror TLA+ Next actions
// =========================================================================

/// Protocol events matching TLA+ actions.
#[derive(Debug, Clone)]
enum ProtocolEvent {
    /// TLA+ SendData: on_data_request.
    SendData,
    /// TLA+ PeerAcks: peer sends RR(nr), acknowledges + clears TxBusy.
    PeerRr(u8),
    /// TLA+ PeerSendsRnr: peer sends RNR, sets TxBusy.
    PeerRnr(u8),
    /// TLA+ PeerSendsFrame: peer sends I-frame with ns.
    PeerIFrame(u8),
    /// TLA+ SessionConsumes: take_data.
    SessionConsume,
}

fn protocol_event_strategy() -> impl Strategy<Value = ProtocolEvent> {
    prop_oneof![
        Just(ProtocolEvent::SendData),
        (0u8..8).prop_map(ProtocolEvent::PeerRr),
        (0u8..8).prop_map(ProtocolEvent::PeerRnr),
        (0u8..8).prop_map(ProtocolEvent::PeerIFrame),
        Just(ProtocolEvent::SessionConsume),
    ]
}

fn apply_event(conn: &mut Connected, ctx: &LinkContext, event: &ProtocolEvent) {
    match event {
        ProtocolEvent::SendData => {
            let _ = conn.on_data_request(ctx, Bytes::from_static(b"x"));
        }
        ProtocolEvent::PeerRr(nr) => {
            let Some(nr_seq) = Seq::new(*nr, Modulus::Mod8) else {
                return;
            };
            if !nr_seq.in_window(conn.va, conn.vs) {
                return;
            }
            let frame = Frame::response_s(
                test_id("NJ7P"),
                test_id("N7LEM"),
                SupervisoryKind::Rr,
                nr_seq,
                Final::NotFinal,
            );
            let _ = conn.on_s_frame(ctx, &frame);
        }
        ProtocolEvent::PeerRnr(nr) => {
            let Some(nr_seq) = Seq::new(*nr, Modulus::Mod8) else {
                return;
            };
            if !nr_seq.in_window(conn.va, conn.vs) {
                return;
            }
            let frame = Frame::response_s(
                test_id("NJ7P"),
                test_id("N7LEM"),
                SupervisoryKind::Rnr,
                nr_seq,
                Final::NotFinal,
            );
            let _ = conn.on_s_frame(ctx, &frame);
        }
        ProtocolEvent::PeerIFrame(ns) => {
            let Some(ns_seq) = Seq::new(*ns, Modulus::Mod8) else {
                return;
            };
            let frame = Frame::command_i(
                test_id("NJ7P"),
                test_id("N7LEM"),
                ns_seq,
                Seq::zero(Modulus::Mod8),
                Poll::NoPoll,
                Pid::NoLayer3,
                b"data",
            );
            let _ = conn.on_i_frame(ctx, &frame);
        }
        ProtocolEvent::SessionConsume => {
            let _ = conn.take_data(ctx);
        }
    }
}

// =========================================================================
// Invariants — direct translations of TLA+ SafetyInvariant
// =========================================================================

/// TLA+ PendingCountMatchesWindow: ModSub(vs, va) = pending_count
fn pending_count_matches_window(conn: &Connected) {
    let outstanding = conn.vs.distance_from(conn.va) as usize;
    assert_eq!(
        outstanding,
        conn.pending_iframes.len(),
        "PendingCountMatchesWindow: vs={} va={} outstanding={} pending={}",
        conn.vs.value(),
        conn.va.value(),
        outstanding,
        conn.pending_iframes.len()
    );
}

/// TLA+ SendWindowBounded: ModSub(vs, va) <= WindowSize
fn send_window_bounded(conn: &Connected) {
    let outstanding = conn.vs.distance_from(conn.va) as usize;
    let window_size = conn.recv_window.capacity();
    assert!(
        outstanding <= window_size,
        "SendWindowBounded: outstanding={outstanding} window_size={window_size}"
    );
}

/// TLA+ RecvWindowBounded: RecvWindowExtent <= WindowSize
fn recv_window_bounded(conn: &Connected) {
    let extent = conn
        .recv_window
        .high()
        .distance_from(conn.recv_window.low()) as usize;
    assert!(
        extent <= conn.recv_window.capacity(),
        "RecvWindowBounded: extent={extent} capacity={}",
        conn.recv_window.capacity()
    );
}

/// TLA+ RxBusyOnlyWhenFull: IsRxBusy(flow_state) => RecvWindowFull
fn rx_busy_only_when_full(conn: &Connected) {
    if conn.flow.rx_busy() {
        assert!(
            conn.recv_window.is_full(),
            "RxBusyOnlyWhenFull: flow is rx-busy but window not full"
        );
    }
}

/// TLA+ EmptyImpliesClear: RecvWindowEmpty => all slots FALSE.
/// Checks that when low == high, no slots are occupied.
fn empty_implies_clear(conn: &Connected) {
    if conn.recv_window.low() == conn.recv_window.high() {
        assert_eq!(
            conn.recv_window.occupancy(),
            0,
            "EmptyImpliesClear: window empty (low==high) but occupancy={}",
            conn.recv_window.occupancy()
        );
    }
}

/// TLA+ NoAliasing: distinct ns values in [vr, recv_high) map to
/// distinct buffer slots.  We verify via occupancy: the number of
/// occupied slots equals the number of distinct sequence numbers
/// that have been inserted without being consumed.
fn no_aliasing(conn: &Connected) {
    let extent = conn
        .recv_window
        .high()
        .distance_from(conn.recv_window.low()) as usize;
    let occupancy = conn.recv_window.occupancy();
    assert!(
        occupancy <= extent,
        "NoAliasing: occupancy={occupancy} > extent={extent} \
         (more slots filled than sequence numbers in [low, high))"
    );
}

/// Rust-specific: vr == recv_window.low() always.
fn vr_matches_low(conn: &Connected) {
    assert_eq!(
        conn.vr,
        conn.recv_window.low(),
        "VrMatchesLow: vr={} recv_window.low()={}",
        conn.vr.value(),
        conn.recv_window.low().value()
    );
}

fn check_all_invariants(conn: &Connected) {
    pending_count_matches_window(conn);
    send_window_bounded(conn);
    recv_window_bounded(conn);
    rx_busy_only_when_full(conn);
    empty_implies_clear(conn);
    no_aliasing(conn);
    vr_matches_low(conn);
}

// =========================================================================
// Proptest suites
// =========================================================================

proptest! {
    #[test]
    fn random_events_preserve_invariants(
        events in prop::collection::vec(protocol_event_strategy(), 1..30)
    ) {
        let ctx = test_ctx();
        let mut conn = default_connected();
        check_all_invariants(&conn);

        for event in &events {
            apply_event(&mut conn, &ctx, event);
            check_all_invariants(&conn);
        }
    }

    #[test]
    fn send_ack_preserves_pending_count(
        send_count in 1u8..5,
        ack_nr in 0u8..5,
    ) {
        let ctx = test_ctx();
        let mut conn = default_connected();

        for _ in 0..send_count {
            let _ = conn.on_data_request(&ctx, Bytes::from_static(b"x"));
        }

        let nr = Seq::new(ack_nr.min(conn.vs.value()), Modulus::Mod8).unwrap();
        if nr.in_window(conn.va, conn.vs) {
            let frame = Frame::response_s(
                test_id("NJ7P"), test_id("N7LEM"),
                SupervisoryKind::Rr, nr, Final::NotFinal,
            );
            let _ = conn.on_s_frame(&ctx, &frame);
        }

        check_all_invariants(&conn);
    }

    #[test]
    fn recv_insert_consume_bounded(
        inserts in prop::collection::vec(0u8..8, 1..8),
        consumes in 0u8..8,
    ) {
        let ctx = test_ctx();
        let mut conn = default_connected();

        for &ns in &inserts {
            if let Some(ns_seq) = Seq::new(ns, Modulus::Mod8) {
                let frame = Frame::command_i(
                    test_id("NJ7P"), test_id("N7LEM"),
                    ns_seq, Seq::zero(Modulus::Mod8),
                    Poll::NoPoll, Pid::NoLayer3, b"d",
                );
                let _ = conn.on_i_frame(&ctx, &frame);
            }
        }

        check_all_invariants(&conn);

        for _ in 0..consumes {
            let _ = conn.take_data(&ctx);
        }

        check_all_invariants(&conn);
    }

    /// RNR flow control: after peer sends RNR, we cannot send data.
    /// After peer sends RR, we can send again.
    #[test]
    fn rnr_flow_control_preserves_invariants(
        pre_send in 0u8..4,
        post_send in 0u8..4,
    ) {
        let ctx = test_ctx();
        let mut conn = default_connected();

        for _ in 0..pre_send {
            let _ = conn.on_data_request(&ctx, Bytes::from_static(b"x"));
        }

        // Peer sends RNR — sets TxBusy.
        let rnr = Frame::response_s(
            test_id("NJ7P"), test_id("N7LEM"),
            SupervisoryKind::Rnr,
            conn.va,
            Final::NotFinal,
        );
        let _ = conn.on_s_frame(&ctx, &rnr);
        check_all_invariants(&conn);
        assert!(conn.flow.tx_busy(), "RNR should set TxBusy");

        // SendData while TxBusy should be rejected.
        for _ in 0..post_send {
            let _ = conn.on_data_request(&ctx, Bytes::from_static(b"y"));
        }
        check_all_invariants(&conn);

        // Peer sends RR — clears TxBusy.
        let rr = Frame::response_s(
            test_id("NJ7P"), test_id("N7LEM"),
            SupervisoryKind::Rr,
            conn.va,
            Final::NotFinal,
        );
        let _ = conn.on_s_frame(&ctx, &rr);
        check_all_invariants(&conn);
    }
}
