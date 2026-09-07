//! Property-based tests for the AX.25 connected-mode state machine.
//!
//! Each invariant corresponds to a safety property in the TLA+ model
//! (`docs/formal/ax25_connected.tla`).  Random event sequences exercise
//! the state machine and check invariants after every transition.

#![cfg(test)]

use std::num::NonZeroU32;

use bytes::Bytes;
use proptest::prelude::*;

use super::frame::{ControlField, Frame, Modulus, PollFinal, Seq, SupervisoryKind};
use super::state::{
    Connected, Disconnected, LinkContext, NegotiatedParams, RejectMode, TimerRecovery,
    TimerRecoveryT1Result, WindowSize, Windows,
};
use super::{Final, Pid, Poll};
use crate::station::{self, WireId};

fn test_id(call: &str) -> station::Id {
    station::Id::try_from(call).unwrap()
}

fn default_connected() -> (Connected, Windows) {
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
        NonZeroU32::new(1200).unwrap(),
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
    /// TLA+ SessionConsumes: take_rx_data.
    SessionConsume,
}

fn protocol_event_strategy(modulus: u8) -> impl Strategy<Value = ProtocolEvent> {
    prop_oneof![
        2 => Just(ProtocolEvent::SendData),
        2 => (0u8..modulus).prop_map(ProtocolEvent::PeerRr),
        1 => (0u8..modulus).prop_map(ProtocolEvent::PeerRnr),
        3 => Just(ProtocolEvent::PeerIFrame),
        1 => Just(ProtocolEvent::PeerLosesFrame),
        2 => Just(ProtocolEvent::SessionConsume),
    ]
}

fn mod8_event_strategy() -> impl Strategy<Value = ProtocolEvent> {
    protocol_event_strategy(8)
}

fn mod128_event_strategy() -> impl Strategy<Value = ProtocolEvent> {
    protocol_event_strategy(128)
}

fn connected_mod128() -> (Connected, Windows) {
    Connected::initial(
        Modulus::Mod128,
        RejectMode::Rej,
        WindowSize::new(32, Modulus::Mod128).unwrap(),
    )
}

fn ctx_mod128() -> LinkContext {
    let mut params = NegotiatedParams::v2_0_defaults();
    params.modulus = Modulus::Mod128;
    params.window_size = WindowSize::new(32, Modulus::Mod128).unwrap();
    LinkContext::new(
        test_id("NJ7P"),
        test_id("N7LEM"),
        params,
        NonZeroU32::new(1200).unwrap(),
    )
}

/// Tracks peer-side state for realistic event generation.
struct PeerState {
    /// Peer's V(S) — next sequence number the peer will send.
    peer_vs: Seq,
}

impl PeerState {
    fn for_modulus(modulus: Modulus) -> Self {
        Self {
            peer_vs: Seq::zero(modulus),
        }
    }
}

/// Apply a protocol event.  Reads modulus from `conn.modulus`.
fn apply_event(
    conn: &mut Connected,
    ctx: &LinkContext,
    w: &mut Windows,
    peer: &mut PeerState,
    event: &ProtocolEvent,
) {
    let modulus = conn.modulus(w);
    match event {
        ProtocolEvent::SendData => {
            let _ = conn.on_data_request(ctx, w, Pid::NoLayer3, Bytes::from_static(b"x"));
        }
        ProtocolEvent::PeerRr(nr) => {
            let Some(nr_seq) = Seq::new(*nr, modulus) else {
                return;
            };
            if !nr_seq.in_window(conn.va(w), conn.vs(w)) {
                return;
            }
            let frame = Frame::response_s(
                test_id("NJ7P"),
                test_id("N7LEM"),
                SupervisoryKind::Rr,
                nr_seq,
                Final::NotFinal,
            );
            let _ = conn.on_s_frame(ctx, w, &frame);
        }
        ProtocolEvent::PeerRnr(nr) => {
            let Some(nr_seq) = Seq::new(*nr, modulus) else {
                return;
            };
            if !nr_seq.in_window(conn.va(w), conn.vs(w)) {
                return;
            }
            let frame = Frame::response_s(
                test_id("NJ7P"),
                test_id("N7LEM"),
                SupervisoryKind::Rnr,
                nr_seq,
                Final::NotFinal,
            );
            let _ = conn.on_s_frame(ctx, w, &frame);
        }
        ProtocolEvent::PeerIFrame => {
            let frame = Frame::command_i(
                test_id("NJ7P"),
                test_id("N7LEM"),
                peer.peer_vs,
                Seq::zero(modulus),
                Poll::NoPoll,
                Pid::NoLayer3,
                b"data",
            );
            let _ = conn.on_i_frame(ctx, w, &frame);
            peer.peer_vs = peer.peer_vs.next();
        }
        ProtocolEvent::PeerLosesFrame => {
            peer.peer_vs = peer.peer_vs.next();
        }
        ProtocolEvent::SessionConsume => {
            let _ = conn.take_rx_data(ctx, w);
        }
    }
}

// =========================================================================
// Invariants — direct translations of TLA+ SafetyInvariant
// =========================================================================

fn recv_window_extent(w: &Windows) -> usize {
    w.rx.high().distance_from(w.rx.low()) as usize
}

/// TLA+ PendingCountMatchesWindow: ModSub(vs, va) = pending_count
fn pending_count_matches_window(conn: &Connected, w: &Windows) {
    let outstanding = conn.vs(w).distance_from(conn.va(w)) as usize;
    assert_eq!(
        outstanding,
        w.tx.outstanding() as usize,
        "PendingCountMatchesWindow: vs={} va={} outstanding={} pending={}",
        conn.vs(w).value(),
        conn.va(w).value(),
        outstanding,
        w.tx.outstanding() as usize
    );
}

/// TLA+ SendWindowBounded + AckNeverExceedsSend:
/// ModSub(vs, va) <= WindowSize.
fn send_window_bounded(conn: &Connected, w: &Windows, ctx: &LinkContext) {
    let outstanding = conn.vs(w).distance_from(conn.va(w)) as usize;
    let window_size = ctx.params.window_size.get() as usize;
    assert!(
        outstanding <= window_size,
        "SendWindowBounded: outstanding={outstanding} window_size={window_size}"
    );
}

/// TLA+ RecvWindowBounded: RecvWindowExtent <= WindowSize
fn recv_window_bounded(w: &Windows, extent: usize) {
    assert!(
        extent <= w.rx.capacity(),
        "RecvWindowBounded: extent={extent} capacity={}",
        w.rx.capacity()
    );
}

/// TLA+ RxBusyOnlyWhenFull: IsRxBusy(flow_state) => RecvWindowFull
fn rx_busy_only_when_full(conn: &Connected, w: &Windows) {
    if conn.flow.rx_busy() {
        assert!(
            w.rx.is_full(),
            "RxBusyOnlyWhenFull: flow is rx-busy but window not full"
        );
    }
}

/// TLA+ EmptyImpliesClear: RecvWindowEmpty => all slots FALSE.
fn empty_implies_clear(w: &Windows, occupancy: usize) {
    if w.rx.low() == w.rx.high() {
        assert_eq!(
            occupancy, 0,
            "EmptyImpliesClear: window empty (low==high) but occupancy={occupancy}",
        );
    }
}

/// TLA+ NoAliasing: distinct ns values in [vr, high) cannot alias
/// to the same buffer slot.  Occupancy can never exceed the window
/// extent — if it did, two distinct ns values would share a slot.
fn no_aliasing(extent: usize, occupancy: usize) {
    assert!(
        occupancy <= extent,
        "NoAliasing: occupancy={occupancy} > extent={extent}"
    );
}

fn check_all_invariants(conn: &Connected, w: &Windows, ctx: &LinkContext) {
    let extent = recv_window_extent(w);
    let occupancy = w.rx.occupancy();

    pending_count_matches_window(conn, w);
    send_window_bounded(conn, w, ctx);
    recv_window_bounded(w, extent);
    rx_busy_only_when_full(conn, w);
    empty_implies_clear(w, occupancy);
    no_aliasing(extent, occupancy);
}

// =========================================================================
// Proptest suites
// =========================================================================

proptest! {
    /// Core suite: random event sequences with all TLA+ actions.
    #[test]
    fn random_events_preserve_invariants(
        events in prop::collection::vec(mod8_event_strategy(), 1..40)
    ) {
        let ctx = test_ctx();
        let (mut conn, mut w) = default_connected();
        let mut peer = PeerState::for_modulus(Modulus::Mod8);
        check_all_invariants(&conn, &w, &ctx);

        for event in &events {
            apply_event(&mut conn, &ctx, &mut w, &mut peer, event);
            check_all_invariants(&conn, &w, &ctx);
        }
    }

    /// Send + ack: pending count stays consistent.
    #[test]
    fn send_ack_preserves_pending_count(
        send_count in 1u8..5,
        ack_nr in 0u8..5,
    ) {
        let ctx = test_ctx();
        let (mut conn, mut w) = default_connected();
        let mut peer = PeerState::for_modulus(Modulus::Mod8);

        for _ in 0..send_count {
            apply_event(&mut conn, &ctx, &mut w, &mut peer, &ProtocolEvent::SendData);
        }

        let nr = Seq::new(ack_nr.min(conn.vs(&w).value()), Modulus::Mod8).unwrap();
        if nr.in_window(conn.va(&w), conn.vs(&w)) {
            let frame = Frame::response_s(
                test_id("NJ7P"), test_id("N7LEM"),
                SupervisoryKind::Rr, nr, Final::NotFinal,
            );
            let _ = conn.on_s_frame(&ctx, &mut w, &frame);
        }

        check_all_invariants(&conn, &w, &ctx);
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
        let (mut conn, mut w) = default_connected();
        let mut peer = PeerState::for_modulus(Modulus::Mod8);

        for event in &events {
            apply_event(&mut conn, &ctx, &mut w, &mut peer, event);
            check_all_invariants(&conn, &w, &ctx);
        }
    }

    /// RNR flow control cycle: send → RNR → blocked → RR → unblocked.
    #[test]
    fn rnr_flow_control_preserves_invariants(
        pre_send in 0u8..4,
        post_send in 0u8..4,
    ) {
        let ctx = test_ctx();
        let (mut conn, mut w) = default_connected();
        let mut peer = PeerState::for_modulus(Modulus::Mod8);

        for _ in 0..pre_send {
            apply_event(&mut conn, &ctx, &mut w, &mut peer, &ProtocolEvent::SendData);
        }

        // Peer sends RNR — sets TxBusy.
        let rnr = Frame::response_s(
            test_id("NJ7P"), test_id("N7LEM"),
            SupervisoryKind::Rnr, conn.va(&w), Final::NotFinal,
        );
        let _ = conn.on_s_frame(&ctx, &mut w, &rnr);
        check_all_invariants(&conn, &w, &ctx);
        assert!(conn.flow.tx_busy(), "RNR should set TxBusy");

        // SendData while TxBusy should be rejected.
        for _ in 0..post_send {
            apply_event(&mut conn, &ctx, &mut w, &mut peer, &ProtocolEvent::SendData);
        }
        check_all_invariants(&conn, &w, &ctx);

        // Peer sends RR — clears TxBusy.
        let rr = Frame::response_s(
            test_id("NJ7P"), test_id("N7LEM"),
            SupervisoryKind::Rr, conn.va(&w), Final::NotFinal,
        );
        let _ = conn.on_s_frame(&ctx, &mut w, &rr);
        check_all_invariants(&conn, &w, &ctx);
        assert!(!conn.flow.tx_busy(), "RR should clear TxBusy");
    }

    /// BothBusy: receive window full + peer RNR simultaneously.
    /// take_rx_data must transition BothBusy → TxBusy, not BothBusy → Ready.
    #[test]
    fn both_busy_take_rx_data_preserves_tx_busy(
        drain_count in 1u8..4,
    ) {
        let ctx = test_ctx();
        let (mut conn, mut w) = default_connected();
        let mut peer = PeerState::for_modulus(Modulus::Mod8);

        // Fill receive window (capacity 4).
        for _ in 0..4 {
            apply_event(&mut conn, &ctx, &mut w, &mut peer, &ProtocolEvent::PeerIFrame);
        }
        assert!(w.rx.is_full(), "window should be full after 4 inserts");

        // RxBusy is reactive: triggered by the next frame failing to insert.
        apply_event(&mut conn, &ctx, &mut w, &mut peer, &ProtocolEvent::PeerIFrame);
        assert!(conn.flow.rx_busy(), "should be rx-busy after failed insert into full window");

        // Peer sends RNR → BothBusy.
        let rnr = Frame::response_s(
            test_id("NJ7P"), test_id("N7LEM"),
            SupervisoryKind::Rnr, conn.va(&w), Final::NotFinal,
        );
        let _ = conn.on_s_frame(&ctx, &mut w, &rnr);
        check_all_invariants(&conn, &w, &ctx);
        assert!(conn.flow.rx_busy(), "should still be rx-busy");
        assert!(conn.flow.tx_busy(), "should be tx-busy after RNR");

        // Consume frames — BothBusy should transition to TxBusy, not Ready.
        for _ in 0..drain_count {
            let _ = conn.take_rx_data(&ctx, &mut w);
            check_all_invariants(&conn, &w, &ctx);
            assert!(conn.flow.tx_busy(),
                "TxBusy must persist through take_rx_data — only RR clears it");
        }
    }

    /// Window saturation: fill receive window, then drain.
    /// Invariants hold throughout the fill/drain cycle.
    #[test]
    fn window_fill_and_drain(
        fill_count in 1u8..6,
        drain_count in 0u8..6,
    ) {
        let ctx = test_ctx();
        let (mut conn, mut w) = default_connected();
        let mut peer = PeerState::for_modulus(Modulus::Mod8);

        for _ in 0..fill_count {
            apply_event(&mut conn, &ctx, &mut w, &mut peer, &ProtocolEvent::PeerIFrame);
            check_all_invariants(&conn, &w, &ctx);
        }

        for _ in 0..drain_count {
            apply_event(&mut conn, &ctx, &mut w, &mut peer, &ProtocolEvent::SessionConsume);
            check_all_invariants(&conn, &w, &ctx);
        }
    }
}

// =========================================================================
// Mod128 proptest suites — same invariants, larger sequence space
// =========================================================================

proptest! {
    /// Mod128 core suite: random event sequences.
    #[test]
    fn mod128_random_events_preserve_invariants(
        events in prop::collection::vec(mod128_event_strategy(), 1..40)
    ) {
        let ctx = ctx_mod128();
        let (mut conn, mut w) = connected_mod128();
        let mut peer = PeerState::for_modulus(Modulus::Mod128);
        check_all_invariants(&conn, &w, &ctx);

        for event in &events {
            apply_event(&mut conn, &ctx, &mut w, &mut peer, event);
            check_all_invariants(&conn, &w, &ctx);
        }
    }

    /// Mod128 receive with gaps.
    #[test]
    fn mod128_recv_with_gaps_preserves_invariants(
        events in prop::collection::vec(
            prop_oneof![
                3 => Just(ProtocolEvent::PeerIFrame),
                1 => Just(ProtocolEvent::PeerLosesFrame),
                2 => Just(ProtocolEvent::SessionConsume),
            ],
            1..30
        )
    ) {
        let ctx = ctx_mod128();
        let (mut conn, mut w) = connected_mod128();
        let mut peer = PeerState::for_modulus(Modulus::Mod128);

        for event in &events {
            apply_event(&mut conn, &ctx, &mut w, &mut peer, event);
            check_all_invariants(&conn, &w, &ctx);
        }
    }

    /// Mod128 window saturation: fill and drain with larger capacity.
    #[test]
    fn mod128_window_fill_and_drain(
        fill_count in 1u8..35,
        drain_count in 0u8..35,
    ) {
        let ctx = ctx_mod128();
        let (mut conn, mut w) = connected_mod128();
        let mut peer = PeerState::for_modulus(Modulus::Mod128);

        for _ in 0..fill_count {
            apply_event(&mut conn, &ctx, &mut w, &mut peer, &ProtocolEvent::PeerIFrame);
            check_all_invariants(&conn, &w, &ctx);
        }

        for _ in 0..drain_count {
            apply_event(&mut conn, &ctx, &mut w, &mut peer, &ProtocolEvent::SessionConsume);
            check_all_invariants(&conn, &w, &ctx);
        }
    }
}

// =========================================================================
// SREJ proptest suites — gap-heavy event mix with selective reject
// =========================================================================

proptest! {
    /// SREJ Mod8: random events with gaps exercise selective reject.
    #[test]
    fn srej_mod8_random_events(
        events in prop::collection::vec(
            prop_oneof![
                2 => Just(ProtocolEvent::SendData),
                1 => (0u8..8).prop_map(ProtocolEvent::PeerRr),
                3 => Just(ProtocolEvent::PeerIFrame),
                2 => Just(ProtocolEvent::PeerLosesFrame),
                2 => Just(ProtocolEvent::SessionConsume),
            ],
            1..30
        )
    ) {
        let ctx = test_ctx();
        let (mut conn, mut w) = Connected::initial(
            Modulus::Mod8,
            RejectMode::Srej,
            WindowSize::new(4, Modulus::Mod8).unwrap(),
        );
        let mut peer = PeerState::for_modulus(Modulus::Mod8);

        for event in &events {
            apply_event(&mut conn, &ctx, &mut w, &mut peer, event);
            check_all_invariants(&conn, &w, &ctx);
        }
    }

    /// SREJ Mod128: selective reject with larger sequence space.
    #[test]
    fn srej_mod128_random_events(
        events in prop::collection::vec(
            prop_oneof![
                2 => Just(ProtocolEvent::SendData),
                1 => (0u8..128).prop_map(ProtocolEvent::PeerRr),
                3 => Just(ProtocolEvent::PeerIFrame),
                2 => Just(ProtocolEvent::PeerLosesFrame),
                2 => Just(ProtocolEvent::SessionConsume),
            ],
            1..30
        )
    ) {
        let ctx = ctx_mod128();
        let (mut conn, mut w) = Connected::initial(
            Modulus::Mod128,
            RejectMode::Srej,
            WindowSize::new(32, Modulus::Mod128).unwrap(),
        );
        let mut peer = PeerState::for_modulus(Modulus::Mod128);

        for event in &events {
            apply_event(&mut conn, &ctx, &mut w, &mut peer, event);
            check_all_invariants(&conn, &w, &ctx);
        }
    }
}

// =========================================================================
// Lifecycle proptest suites — derived from TLA+ model actions
// =========================================================================

/// Link test state: mirrors TLA+ link_state variable.
/// Tracks Connected and TimerRecovery; Disconnected is terminal.
enum LinkTestState {
    Connected(Connected, Windows),
    TimerRecovery(TimerRecovery, Windows),
    Disconnected(Disconnected),
}

/// Events that include lifecycle and timer recovery transitions.
/// Maps directly to TLA+ Next actions.
#[derive(Debug, Clone)]
enum LifecycleEvent {
    // Connected-mode data transfer.
    SendData,
    PeerRr(u8),
    PeerRnr(u8),
    PeerIFrame,
    PeerLosesFrame,
    SessionConsume,
    // Timer recovery (TLA+ T3Expired, T1Expired, FinalResponse).
    T3Expired,
    T1Expired,
    FinalResponseRr(u8),
    FinalResponseRnr(u8),
    // XID (TLA+ XidNegotiate).  Not in the random strategy since
    // it requires vs=vr=va=0; tested in xid_then_data_exchange.
    #[allow(dead_code)]
    XidNegotiate(u8),
    // Link reset (TLA+ PeerSabmWhileConnected).
    PeerSabmReset,
}

fn lifecycle_event_strategy(modulus: u8) -> impl Strategy<Value = LifecycleEvent> {
    prop_oneof![
        3 => Just(LifecycleEvent::SendData),
        2 => (0u8..modulus).prop_map(LifecycleEvent::PeerRr),
        1 => (0u8..modulus).prop_map(LifecycleEvent::PeerRnr),
        4 => Just(LifecycleEvent::PeerIFrame),
        1 => Just(LifecycleEvent::PeerLosesFrame),
        3 => Just(LifecycleEvent::SessionConsume),
        1 => Just(LifecycleEvent::T3Expired),
        1 => Just(LifecycleEvent::T1Expired),
        1 => (0u8..modulus).prop_map(LifecycleEvent::FinalResponseRr),
        1 => (0u8..modulus).prop_map(LifecycleEvent::FinalResponseRnr),
        1 => Just(LifecycleEvent::PeerSabmReset),
    ]
}

/// Apply a Connected-mode event (same as apply_event but returns
/// the event if the state doesn't support it).
fn apply_connected_event(
    conn: &mut Connected,
    ctx: &LinkContext,
    w: &mut Windows,
    peer: &mut PeerState,
    event: &LifecycleEvent,
) {
    let modulus = conn.modulus(w);
    match event {
        LifecycleEvent::SendData => {
            let _ = conn.on_data_request(ctx, w, Pid::NoLayer3, Bytes::from_static(b"x"));
        }
        LifecycleEvent::PeerRr(nr) | LifecycleEvent::PeerRnr(nr) => {
            let Some(nr_seq) = Seq::new(*nr, modulus) else {
                return;
            };
            if !nr_seq.in_window(conn.va(w), conn.vs(w)) {
                return;
            }
            let kind = if matches!(event, LifecycleEvent::PeerRnr(_)) {
                SupervisoryKind::Rnr
            } else {
                SupervisoryKind::Rr
            };
            let frame = Frame::response_s(
                test_id("NJ7P"),
                test_id("N7LEM"),
                kind,
                nr_seq,
                Final::NotFinal,
            );
            let _ = conn.on_s_frame(ctx, w, &frame);
        }
        LifecycleEvent::PeerIFrame => {
            let frame = Frame::command_i(
                test_id("NJ7P"),
                test_id("N7LEM"),
                peer.peer_vs,
                Seq::zero(modulus),
                Poll::NoPoll,
                Pid::NoLayer3,
                b"data",
            );
            let _ = conn.on_i_frame(ctx, w, &frame);
            peer.peer_vs = peer.peer_vs.next();
        }
        LifecycleEvent::PeerLosesFrame => {
            peer.peer_vs = peer.peer_vs.next();
        }
        LifecycleEvent::SessionConsume => {
            let _ = conn.take_rx_data(ctx, w);
        }
        _ => {} // Lifecycle events handled at LinkTestState level.
    }
}

fn make_final_response(nr: u8, modulus: Modulus, kind: SupervisoryKind) -> Frame {
    Frame {
        dst: WireId::new(test_id("NJ7P"), false),
        src: WireId::new(test_id("N7LEM"), true),
        digipeaters: vec![],
        control: ControlField::S {
            kind,
            nr: Seq::new(nr, modulus).unwrap_or(Seq::zero(modulus)),
            poll_final: PollFinal::Final(Final::Final),
        },
        pid: None,
        info: Bytes::new(),
    }
}

/// Apply a lifecycle event to the link state.
/// Returns the new state after the event.
fn apply_lifecycle_event(
    state: LinkTestState,
    ctx: &mut LinkContext,
    peer: &mut PeerState,
    event: &LifecycleEvent,
) -> LinkTestState {
    match state {
        LinkTestState::Disconnected(d) => LinkTestState::Disconnected(d),

        LinkTestState::Connected(mut conn, mut w) => match event {
            LifecycleEvent::T3Expired => {
                let (tr, _effects) = conn.on_t3_expired(ctx, &mut w);
                LinkTestState::TimerRecovery(tr, w)
            }
            LifecycleEvent::PeerSabmReset => {
                // SABM-while-connected: reset to fresh Connected.
                let modulus = conn.modulus(&w);
                let ws = ctx.params.window_size;
                let (new_conn, new_w) = Connected::initial(modulus, conn.reject_mode, ws);
                peer.peer_vs = Seq::zero(modulus);
                LinkTestState::Connected(new_conn, new_w)
            }
            LifecycleEvent::XidNegotiate(new_ws_val) => {
                // XID only valid at connection start (vs=vr=va=0).
                if conn.vs(&w).value() != 0 || w.rx.low().value() != 0 || conn.va(&w).value() != 0 {
                    return LinkTestState::Connected(conn, w);
                }
                let modulus = conn.modulus(&w);
                let max = modulus.max_window();
                let clamped = (*new_ws_val as u8).clamp(1, max);
                if let Some(ws) = WindowSize::new(clamped, modulus) {
                    ctx.params.window_size = ws;
                    ctx.params.modulus = modulus;
                    conn.apply_negotiated_params(&mut w, &ctx.params);
                }
                LinkTestState::Connected(conn, w)
            }
            _ => {
                apply_connected_event(&mut conn, ctx, &mut w, peer, event);
                LinkTestState::Connected(conn, w)
            }
        },

        LinkTestState::TimerRecovery(tr, mut w) => match event {
            LifecycleEvent::T1Expired => match tr.on_t1_expired(ctx, &w) {
                TimerRecoveryT1Result::Retry(tr2, _effects) => LinkTestState::TimerRecovery(tr2, w),
                TimerRecoveryT1Result::GiveUp(disc, _effects) => LinkTestState::Disconnected(disc),
            },
            LifecycleEvent::FinalResponseRr(nr) => {
                let modulus = tr.inner.modulus(&w);
                let frame = make_final_response(*nr, modulus, SupervisoryKind::Rr);
                if let Some(nr_seq) = Seq::new(*nr, modulus) {
                    if nr_seq.in_window(tr.inner.va(&w), tr.inner.vs(&w)) {
                        let (conn, _effects) = tr.on_final_response(ctx, &mut w, &frame);
                        return LinkTestState::Connected(conn, w);
                    }
                }
                LinkTestState::TimerRecovery(tr, w)
            }
            LifecycleEvent::FinalResponseRnr(nr) => {
                let modulus = tr.inner.modulus(&w);
                let frame = make_final_response(*nr, modulus, SupervisoryKind::Rnr);
                if let Some(nr_seq) = Seq::new(*nr, modulus) {
                    if nr_seq.in_window(tr.inner.va(&w), tr.inner.vs(&w)) {
                        let (conn, _effects) = tr.on_final_response(ctx, &mut w, &frame);
                        return LinkTestState::Connected(conn, w);
                    }
                }
                LinkTestState::TimerRecovery(tr, w)
            }
            // I-frames and S-frames still accepted during TimerRecovery.
            LifecycleEvent::PeerIFrame
            | LifecycleEvent::SessionConsume
            | LifecycleEvent::PeerRr(_)
            | LifecycleEvent::PeerRnr(_)
            | LifecycleEvent::PeerLosesFrame => {
                let mut conn = tr.inner;
                apply_connected_event(&mut conn, ctx, &mut w, peer, event);
                LinkTestState::TimerRecovery(TimerRecovery { inner: conn }, w)
            }
            // SendData rejected in TimerRecovery, T3 ignored, XID ignored, reset works.
            LifecycleEvent::PeerSabmReset => {
                let modulus = tr.inner.modulus(&w);
                let ws = ctx.params.window_size;
                let (new_conn, new_w) = Connected::initial(modulus, tr.inner.reject_mode, ws);
                peer.peer_vs = Seq::zero(modulus);
                LinkTestState::Connected(new_conn, new_w)
            }
            _ => LinkTestState::TimerRecovery(tr, w),
        },
    }
}

fn check_link_invariants(state: &LinkTestState, ctx: &LinkContext) {
    match state {
        LinkTestState::Connected(conn, w) => check_all_invariants(conn, w, ctx),
        LinkTestState::TimerRecovery(tr, w) => {
            check_all_invariants(&tr.inner, w, ctx);
            // TLA+ RetryBounded.
            assert!(
                tr.inner.retry_count <= ctx.params.max_retries,
                "RetryBounded: retry_count={} > max_retries={}",
                tr.inner.retry_count,
                ctx.params.max_retries
            );
        }
        LinkTestState::Disconnected(_) => {} // No invariants for disconnected.
    }
}

// =========================================================================
// Lifecycle proptest suites
// =========================================================================

proptest! {
    /// Full lifecycle: random events including TimerRecovery and link reset.
    #[test]
    fn lifecycle_random_events(
        events in prop::collection::vec(lifecycle_event_strategy(8), 1..30)
    ) {
        let mut ctx = test_ctx();
        let (conn, w) = default_connected();
        let mut state = LinkTestState::Connected(conn, w);
        let mut peer = PeerState::for_modulus(Modulus::Mod8);
        check_link_invariants(&state, &ctx);

        for event in &events {
            state = apply_lifecycle_event(state, &mut ctx, &mut peer, event);
            check_link_invariants(&state, &ctx);
            if matches!(state, LinkTestState::Disconnected(_)) { break; }
        }
    }

    /// Timer recovery cycle: send data, enter recovery, retry, recover.
    #[test]
    fn timer_recovery_cycle(
        send_count in 1u8..5,
        retry_count in 0u8..4,
        ack_nr in 0u8..8,
        is_rnr in proptest::bool::ANY,
    ) {
        let ctx = test_ctx();
        let (mut conn, mut w) = default_connected();
        let _peer = PeerState::for_modulus(Modulus::Mod8);

        // Send some frames.
        for _ in 0..send_count {
            let _ = conn.on_data_request(&ctx, &mut w, Pid::NoLayer3, Bytes::from_static(b"x"));
        }
        check_all_invariants(&conn, &w, &ctx);

        // T3 → TimerRecovery.
        let (mut tr, _) = conn.on_t3_expired(&ctx, &mut w);
        check_all_invariants(&tr.inner, &w, &ctx);

        // T1 retries.
        for _ in 0..retry_count {
            match tr.on_t1_expired(&ctx, &w) {
                TimerRecoveryT1Result::Retry(tr2, _) => tr = tr2,
                TimerRecoveryT1Result::GiveUp(_, _) => return Ok(()),
            }
            check_all_invariants(&tr.inner, &w, &ctx);
            assert!(
                tr.inner.retry_count <= ctx.params.max_retries,
                "RetryBounded"
            );
        }

        // Final response → back to Connected.
        let modulus = tr.inner.modulus(&w);
        let kind = if is_rnr { SupervisoryKind::Rnr } else { SupervisoryKind::Rr };
        let frame = make_final_response(ack_nr, modulus, kind);
        if let Some(nr) = Seq::new(ack_nr, modulus) {
            if nr.in_window(tr.inner.va(&w), tr.inner.vs(&w)) {
                let (recovered, _) = tr.on_final_response(&ctx, &mut w, &frame);
                check_all_invariants(&recovered, &w, &ctx);
                if is_rnr {
                    assert!(recovered.flow.tx_busy(), "RNR must set TxBusy");
                }
            }
        }
    }

    /// XID followed by data exchange: window_size change, then normal ops.
    #[test]
    fn xid_then_data_exchange(
        new_ws in 1u8..7,
        events in prop::collection::vec(mod8_event_strategy(), 1..20)
    ) {
        let mut ctx = test_ctx();
        let (mut conn, mut w) = default_connected();
        let mut peer = PeerState::for_modulus(Modulus::Mod8);

        // XID changes window size.
        let ws = WindowSize::new(new_ws, Modulus::Mod8).unwrap();
        ctx.params.window_size = ws;
        conn.apply_negotiated_params(&mut w, &ctx.params);
        check_all_invariants(&conn, &w, &ctx);

        // Verify recv_window capacity matches negotiated window.
        assert_eq!(
            w.rx.capacity(), new_ws as usize,
            "recv_window capacity must match negotiated window_size"
        );

        // Normal data exchange.
        for event in &events {
            apply_event(&mut conn, &ctx, &mut w, &mut peer, event);
            check_all_invariants(&conn, &w, &ctx);
        }
    }

    /// SABM-while-connected resets state, then continues.
    #[test]
    fn sabm_reset_then_continue(
        pre_events in prop::collection::vec(mod8_event_strategy(), 1..10),
        post_events in prop::collection::vec(mod8_event_strategy(), 1..10),
    ) {
        let ctx = test_ctx();
        let (mut conn, mut w) = default_connected();
        let mut peer = PeerState::for_modulus(Modulus::Mod8);

        // Build up some state.
        for event in &pre_events {
            apply_event(&mut conn, &ctx, &mut w, &mut peer, event);
            check_all_invariants(&conn, &w, &ctx);
        }

        // SABM reset — fresh Connected.
        let modulus = conn.modulus(&w);
        let ws = ctx.params.window_size;
        let (new_conn, new_w) = Connected::initial(modulus, conn.reject_mode, ws);
        conn = new_conn;
        w = new_w;
        peer = PeerState::for_modulus(modulus);
        check_all_invariants(&conn, &w, &ctx);

        // Invariants must hold immediately after reset.
        assert_eq!(conn.vs(&w).value(), 0);
        assert_eq!(w.rx.low().value(), 0);
        assert_eq!(conn.va(&w).value(), 0);
        assert_eq!(w.tx.outstanding() as usize, 0);
        assert!(!conn.flow.rx_busy());
        assert!(!conn.flow.tx_busy());

        // Continue with more events.
        for event in &post_events {
            apply_event(&mut conn, &ctx, &mut w, &mut peer, event);
            check_all_invariants(&conn, &w, &ctx);
        }
    }

    /// I-frame piggybacked N(R): peer I-frame holds the ack for our sends.
    #[test]
    fn iframe_piggybacked_nr(
        send_count in 1u8..5,
        ack_nr in 0u8..8,
    ) {
        let ctx = test_ctx();
        let (mut conn, mut w) = default_connected();

        // Send some frames so we have pending acks.
        for _ in 0..send_count {
            let _ = conn.on_data_request(&ctx, &mut w, Pid::NoLayer3, Bytes::from_static(b"x"));
        }
        let pre_va = conn.va(&w).value();
        let vs_val = conn.vs(&w).value();

        // Peer sends I-frame with piggybacked N(R).
        let modulus = conn.modulus(&w);
        if let Some(nr_seq) = Seq::new(ack_nr, modulus) {
            if nr_seq.in_window(conn.va(&w), conn.vs(&w)) {
                let frame = Frame::command_i(
                    test_id("NJ7P"), test_id("N7LEM"),
                    Seq::zero(modulus), nr_seq,
                    Poll::NoPoll, Pid::NoLayer3, b"data",
                );
                let _ = conn.on_i_frame(&ctx, &mut w, &frame);

                // V(A) must advance to the piggybacked N(R).
                assert_eq!(
                    conn.va(&w).value(), ack_nr,
                    "I-frame N(R) should advance V(A): pre={pre_va} nr={ack_nr} vs={vs_val}"
                );
                check_all_invariants(&conn, &w, &ctx);
            }
        }
    }
}
