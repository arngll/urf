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
    /// TLA+ PeerAcks: peer sends RR(nr).
    PeerRr(u8),
    /// TLA+ PeerSendsRnr: peer sends RNR(nr).
    PeerRnr(u8),
    /// TLA+ PeerSendsFrame: peer sends I-frame (ns from peer_vs).
    PeerIFrame,
    /// TLA+ PeerLosesFrame: peer skips a sequence number (gap).
    PeerLosesFrame,
    /// TLA+ SessionConsumes: take_data.
    SessionConsume,
}

fn protocol_event_strategy() -> impl Strategy<Value = ProtocolEvent> {
    prop_oneof![
        2 => Just(ProtocolEvent::SendData),
        2 => (0u8..8).prop_map(ProtocolEvent::PeerRr),
        1 => (0u8..8).prop_map(ProtocolEvent::PeerRnr),
        3 => Just(ProtocolEvent::PeerIFrame),
        1 => Just(ProtocolEvent::PeerLosesFrame),
        2 => Just(ProtocolEvent::SessionConsume),
    ]
}

/// Tracks peer-side state for realistic event generation.
struct PeerState {
    /// Peer's V(S) — next sequence number the peer will send.
    peer_vs: Seq,
}

impl PeerState {
    fn new() -> Self {
        Self {
            peer_vs: Seq::zero(Modulus::Mod8),
        }
    }
}

fn apply_event(
    conn: &mut Connected,
    ctx: &LinkContext,
    peer: &mut PeerState,
    event: &ProtocolEvent,
) {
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
        ProtocolEvent::PeerIFrame => {
            // Use tracked peer_vs for realistic sequencing.
            let frame = Frame::command_i(
                test_id("NJ7P"),
                test_id("N7LEM"),
                peer.peer_vs,
                Seq::zero(Modulus::Mod8),
                Poll::NoPoll,
                Pid::NoLayer3,
                b"data",
            );
            let _ = conn.on_i_frame(ctx, &frame);
            peer.peer_vs = peer.peer_vs.next();
        }
        ProtocolEvent::PeerLosesFrame => {
            // TLA+ PeerLosesFrame: skip a sequence number.
            // The peer increments vs without sending, creating a gap.
            peer.peer_vs = peer.peer_vs.next();
        }
        ProtocolEvent::SessionConsume => {
            let _ = conn.take_data(ctx);
        }
    }
}

// =========================================================================
// Invariants — direct translations of TLA+ SafetyInvariant
// =========================================================================

/// TLA+ TypeOK: all state variables in valid ranges.
fn type_ok(conn: &Connected) {
    assert!(
        conn.vs.value() < 8,
        "TypeOK: vs={} out of range",
        conn.vs.value()
    );
    assert!(
        conn.va.value() < 8,
        "TypeOK: va={} out of range",
        conn.va.value()
    );
    assert!(
        conn.vr.value() < 8,
        "TypeOK: vr={} out of range",
        conn.vr.value()
    );
    assert!(
        conn.pending_iframes.len() <= conn.recv_window.capacity(),
        "TypeOK: pending_count={} > window_size={}",
        conn.pending_iframes.len(),
        conn.recv_window.capacity()
    );
}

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

/// TLA+ NoAliasing: occupancy never exceeds window extent.
fn no_aliasing(conn: &Connected) {
    let extent = conn
        .recv_window
        .high()
        .distance_from(conn.recv_window.low()) as usize;
    let occupancy = conn.recv_window.occupancy();
    assert!(
        occupancy <= extent,
        "NoAliasing: occupancy={occupancy} > extent={extent}"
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

/// AckNeverExceedsSend: va is always in [0, vs] modularly.
/// Equivalently: distance(vs, va) <= window_size.
fn ack_never_exceeds_send(conn: &Connected) {
    let d = conn.vs.distance_from(conn.va);
    assert!(
        d as usize <= conn.recv_window.capacity(),
        "AckNeverExceedsSend: vs={} va={} distance={}",
        conn.vs.value(),
        conn.va.value(),
        d
    );
}

fn check_all_invariants(conn: &Connected) {
    type_ok(conn);
    pending_count_matches_window(conn);
    send_window_bounded(conn);
    recv_window_bounded(conn);
    rx_busy_only_when_full(conn);
    empty_implies_clear(conn);
    no_aliasing(conn);
    vr_matches_low(conn);
    ack_never_exceeds_send(conn);
}

// =========================================================================
// Proptest suites
// =========================================================================

proptest! {
    /// Core suite: random event sequences with all TLA+ actions.
    #[test]
    fn random_events_preserve_invariants(
        events in prop::collection::vec(protocol_event_strategy(), 1..40)
    ) {
        let ctx = test_ctx();
        let mut conn = default_connected();
        let mut peer = PeerState::new();
        check_all_invariants(&conn);

        for event in &events {
            apply_event(&mut conn, &ctx, &mut peer, event);
            check_all_invariants(&conn);
        }
    }

    /// Send + ack: pending count stays consistent.
    #[test]
    fn send_ack_preserves_pending_count(
        send_count in 1u8..5,
        ack_nr in 0u8..5,
    ) {
        let ctx = test_ctx();
        let mut conn = default_connected();
        let mut peer = PeerState::new();

        for _ in 0..send_count {
            apply_event(&mut conn, &ctx, &mut peer, &ProtocolEvent::SendData);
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

    /// Receive with gaps: PeerLosesFrame creates gaps that test
    /// SREJ/REJ and out-of-order delivery.
    #[test]
    fn recv_with_gaps_preserves_invariants(
        events in prop::collection::vec(
            prop_oneof![
                3 => Just(ProtocolEvent::PeerIFrame),
                1 => Just(ProtocolEvent::PeerLosesFrame),
                2 => Just(ProtocolEvent::SessionConsume),
            ],
            1..20
        )
    ) {
        let ctx = test_ctx();
        let mut conn = default_connected();
        let mut peer = PeerState::new();

        for event in &events {
            apply_event(&mut conn, &ctx, &mut peer, event);
            check_all_invariants(&conn);
        }
    }

    /// RNR flow control cycle: send → RNR → blocked → RR → unblocked.
    #[test]
    fn rnr_flow_control_preserves_invariants(
        pre_send in 0u8..4,
        post_send in 0u8..4,
    ) {
        let ctx = test_ctx();
        let mut conn = default_connected();
        let mut peer = PeerState::new();

        for _ in 0..pre_send {
            apply_event(&mut conn, &ctx, &mut peer, &ProtocolEvent::SendData);
        }

        // Peer sends RNR — sets TxBusy.
        let rnr = Frame::response_s(
            test_id("NJ7P"), test_id("N7LEM"),
            SupervisoryKind::Rnr, conn.va, Final::NotFinal,
        );
        let _ = conn.on_s_frame(&ctx, &rnr);
        check_all_invariants(&conn);
        assert!(conn.flow.tx_busy(), "RNR should set TxBusy");

        // SendData while TxBusy should be rejected.
        for _ in 0..post_send {
            apply_event(&mut conn, &ctx, &mut peer, &ProtocolEvent::SendData);
        }
        check_all_invariants(&conn);

        // Peer sends RR — clears TxBusy.
        let rr = Frame::response_s(
            test_id("NJ7P"), test_id("N7LEM"),
            SupervisoryKind::Rr, conn.va, Final::NotFinal,
        );
        let _ = conn.on_s_frame(&ctx, &rr);
        check_all_invariants(&conn);
    }

    /// Window saturation: fill receive window, then drain.
    /// Invariants hold throughout the fill/drain cycle.
    #[test]
    fn window_fill_and_drain(
        fill_count in 1u8..6,
        drain_count in 0u8..6,
    ) {
        let ctx = test_ctx();
        let mut conn = default_connected();
        let mut peer = PeerState::new();

        for _ in 0..fill_count {
            apply_event(&mut conn, &ctx, &mut peer, &ProtocolEvent::PeerIFrame);
            check_all_invariants(&conn);
        }

        for _ in 0..drain_count {
            apply_event(&mut conn, &ctx, &mut peer, &ProtocolEvent::SessionConsume);
            check_all_invariants(&conn);
        }
    }
}
