// SPDX-License-Identifier: ISC

//! The state machine's specification as worked examples: each state's
//! answer to each frame, poll and timer; the receive window's filing,
//! acknowledging and SREJ recovery; the XID exchange that settles the
//! modulus; and the TLA+ model's traces replayed against the code.

use super::*;
use bytes::Bytes;
use urf::ax25::codec::{Body, CommandResponse};
use urf_protocol::ax25::{ControlField, Pid, PollFinal, SupervisoryKind, UnnumberedKind};

use crate::tests::fixtures::{link_context, local_to_remote, remote_to_local};
use crate::timers::TimerChange;
use urf::station::testing::id;

impl Connected {
    /// Drain all frames from the transmit window for transmission.
    pub(crate) fn take_frames(&mut self) -> Vec<Frame> {
        self.windows.tx.take_frames()
    }

    /// Whether SREJ mode is enabled for this link.
    pub(crate) fn srej_enabled(&self) -> bool {
        self.reject_mode == RejectMode::Srej
    }
}

impl IFrame {
    pub(crate) fn of(frame: &Frame) -> Self {
        let Body::I { ns, nr, pid, ref info, .. } = *frame.body() else {
            panic!("not an I-frame");
        };
        Self::new(ns, nr, frame.is_poll(), pid, info.clone())
    }
}

impl SFrame {
    pub(crate) fn of(frame: &Frame) -> Self {
        let ControlField::S { kind, nr, .. } = frame.control() else {
            panic!("not an S-frame");
        };
        Self::new(frame, kind, nr)
    }

    pub(crate) fn answering(kind: SupervisoryKind, nr: Seq) -> Self {
        Self::of(&Frame::response_s(id("NJ7P"), id("N7LEM"), kind, nr, Final::Final))
    }
}

/// The link an asking state's answer brought up.
fn up<M: Asked>(reply: Reply<M>) -> (Connected, WindowEffects) {
    let Reply::Up(Up::Connected(connected), effects) = reply else {
        panic!("the link did not come up");
    };
    (connected, effects)
}

fn default_connected() -> Connected {
    Connected::initial(Recovery::new(RejectMode::Rej, WindowSize::new(4, Modulus::Mod8).unwrap()))
}

// --- T2, the acknowledgment the session's reading owes the peer ---

fn t2_restart(ctx: &LinkContext) -> Timers {
    Timers::start(TimerId::T2, ctx.params.resp_delay)
}

#[test]
fn timers_name_each_change_once_t1_first_and_the_last_word_on_a_timer_stands() {
    let timers = Timers::stop(TimerId::T3).and_start(TimerId::T1, Duration::from_secs(5));
    assert_eq!(
        timers.each().collect::<Vec<_>>(),
        [
            (TimerId::T1, TimerChange::Start(Duration::from_secs(5))),
            (TimerId::T3, TimerChange::Stop),
        ]
    );
    assert_eq!(
        Timers::start(TimerId::T1, Duration::from_secs(5)).and_stop(TimerId::T1),
        Timers::stop(TimerId::T1)
    );
    assert_eq!(Timers::NONE.each().count(), 0);
}

// --- The peer's enquiry ---

#[test]
fn a_poll_is_answered_at_once_with_rr_final_at_vr() {
    let ctx = link_context();
    let mut conn = default_connected();
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));
    let _ = conn.take_rx_data(&ctx).expect("a");
    assert!(conn.conditions.ack_pending);

    let _effects = conn.on_s_frame(
        &ctx,
        SFrame::of(&remote_to_local::s_command(SupervisoryKind::Rr, 0, Poll::Poll)),
    );
    assert_eq!(
        conn.take_frames(),
        vec![local_to_remote::s_response(SupervisoryKind::Rr, 1, Final::Final)]
    );
    assert!(!conn.conditions.ack_pending, "the answer is the acknowledgment T2 owed");
    conn.on_t2_expired(&ctx);
    assert_eq!(conn.take_frames(), vec![]);
}

#[test]
fn a_poll_while_our_receiver_is_busy_is_answered_with_rnr_final() {
    let ctx = link_context();
    let mut conn = default_connected();
    conn.flow.insert(Busy::RX);

    let _effects = conn.on_s_frame(
        &ctx,
        SFrame::of(&remote_to_local::s_command(SupervisoryKind::Rr, 0, Poll::Poll)),
    );
    assert_eq!(
        conn.take_frames(),
        vec![local_to_remote::s_response(SupervisoryKind::Rnr, 0, Final::Final)]
    );
}

#[test]
fn an_i_frame_with_p_set_is_answered_at_once() {
    let ctx = link_context();
    let mut conn = default_connected();
    let frame = poll_i_frame(0, 0, b"a");

    let _effects = conn.on_i_frame(&ctx, IFrame::of(&frame));
    // The frame is ours, whether or not the session has taken it,
    // so V(R) is 1 and the answer says so.
    assert_eq!(
        conn.take_frames(),
        vec![local_to_remote::s_response(SupervisoryKind::Rr, 1, Final::Final)]
    );
}

#[test]
fn a_frame_that_arrives_starts_t2_and_taking_it_says_nothing() {
    let ctx = link_context();
    let mut conn = default_connected();

    // Received is acknowledged: the peer is owed N(R) 1, and T2
    // says when that word goes if no frame takes it first.
    // Its N(R) acknowledges all we have sent, which is nothing: T3
    // watches the link (SDL C4.7).
    let effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));
    assert_eq!(effects.timers, all_acknowledged(&ctx).then(t2_restart(&ctx)));
    assert!(conn.conditions.ack_pending);

    // Taking it tells the peer nothing it does not know.
    let _ = conn.take_rx_data(&ctx).expect("the frame");
    assert_eq!(conn.take_frames(), vec![]);
}

#[test]
fn t2_acknowledges_what_the_window_holds() {
    let ctx = link_context();
    let mut conn = default_connected();
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(1, 0, b"b")));

    conn.on_t2_expired(&ctx);
    assert_eq!(
        conn.take_frames(),
        vec![local_to_remote::s_response(SupervisoryKind::Rr, 2, Final::NotFinal)]
    );
    assert!(!conn.conditions.ack_pending);

    // Nothing more is owed, so T2 again says nothing.
    conn.on_t2_expired(&ctx);
    assert_eq!(conn.take_frames(), vec![]);
}

#[test]
fn an_i_frame_out_satisfies_the_acknowledgment_t2_was_waiting_to_send() {
    let ctx = link_context();
    let mut conn = default_connected();
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));
    let _ = conn.take_rx_data(&ctx).expect("a");
    assert!(conn.conditions.ack_pending);

    let _ = conn
        .on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"x"))
        .expect("room to send");
    assert!(!conn.conditions.ack_pending, "the I-frame's N(R) is the acknowledgment");
    let frames = conn.take_frames();
    assert_eq!(frames.len(), 1);
    assert!(matches!(frames[0].control(), ControlField::I { nr, .. } if nr.value() == 1));
    conn.on_t2_expired(&ctx);
    assert_eq!(conn.take_frames(), vec![]);
}

fn with_a_rej_waiting(ctx: &LinkContext) -> Connected {
    let mut conn = default_connected();
    for ns in [0, 2] {
        let _ = conn.on_i_frame(ctx, IFrame::of(&inbound_i_frame(ns, 0, b"x")));
    }
    conn
}

fn enquiry() -> SFrame {
    SFrame::of(&remote_to_local::s_command(SupervisoryKind::Rr, 0, Poll::Poll))
}

#[test]
fn an_enquiry_is_answered_with_the_rej_an_earlier_frame_drew_where_that_has_not_gone() {
    let ctx = link_context();
    let mut conn = with_a_rej_waiting(&ctx);
    let _ = conn.on_s_frame(&ctx, enquiry());
    let rej = local_to_remote::s_response(SupervisoryKind::Rej, 1, Final::Final);
    assert_eq!(conn.take_frames(), vec![rej]);
}

#[test]
fn an_enquiry_heard_once_the_rej_has_gone_is_answered_rr() {
    let ctx = link_context();
    let mut conn = with_a_rej_waiting(&ctx);
    let rej = local_to_remote::s_response(SupervisoryKind::Rej, 1, Final::NotFinal);
    assert_eq!(conn.take_frames(), vec![rej]);
    let _ = conn.on_s_frame(&ctx, enquiry());
    let rr = local_to_remote::s_response(SupervisoryKind::Rr, 1, Final::Final);
    assert_eq!(conn.take_frames(), vec![rr]);
}

#[test]
fn an_enquiry_is_answered_rr_where_the_frame_a_waiting_rej_asks_for_has_come() {
    let ctx = link_context();
    let mut conn = with_a_rej_waiting(&ctx);
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(1, 0, b"x")));
    let _ = conn.on_s_frame(&ctx, enquiry());
    let rej = local_to_remote::s_response(SupervisoryKind::Rej, 1, Final::NotFinal);
    let rr = local_to_remote::s_response(SupervisoryKind::Rr, 3, Final::Final);
    assert_eq!(conn.take_frames(), vec![rej, rr]);
}

#[test]
fn a_busy_receiver_answers_an_enquiry_rnr_and_leaves_the_waiting_rej() {
    let ctx = link_context();
    let mut conn = with_a_rej_waiting(&ctx);
    conn.flow.insert(Busy::RX);
    let _ = conn.on_s_frame(&ctx, enquiry());
    let rej = local_to_remote::s_response(SupervisoryKind::Rej, 1, Final::NotFinal);
    let rnr = local_to_remote::s_response(SupervisoryKind::Rnr, 1, Final::Final);
    assert_eq!(conn.take_frames(), vec![rej, rnr]);
}

#[test]
fn the_rr_that_clears_busy_acknowledges_only_what_it_names() {
    let ctx = link_context();
    let mut conn = default_connected();
    // The window (4) fills, and the next frame is refused.  All
    // four are acknowledged -- they arrived -- and RNR, which T2
    // sends, says there is no room for a fifth.  RNR names N(R), so
    // nothing is pending after it.
    for n in 0..4u8 {
        let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(n, 0, b"x")));
    }
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(4, 0, b"x")));
    assert_eq!(conn.take_frames(), vec![]);
    conn.on_t2_expired(&ctx);
    assert_eq!(conn.take_frames(), vec![rnr_response(&ctx, 4)]);
    assert!(!conn.conditions.ack_pending);

    // The first take makes room and withdraws the RNR at once,
    // with the same N(R): the peer may send again.
    let _ = conn.take_rx_data(&ctx).expect("first");
    assert_eq!(
        conn.take_frames(),
        vec![local_to_remote::s_response(SupervisoryKind::Rr, 4, Final::NotFinal)]
    );
    assert!(!conn.conditions.ack_pending);

    // The rest are read in silence: the peer knows we have them.
    for _ in 0..3 {
        let _ = conn.take_rx_data(&ctx).expect("more");
        assert_eq!(conn.take_frames(), vec![]);
    }
    conn.on_t2_expired(&ctx);
    assert_eq!(conn.take_frames(), vec![]);
}

// --- WindowSize ---

#[test]
fn window_size_valid_mod8() {
    for k in 1..=7u8 {
        let ws = WindowSize::new(k, Modulus::Mod8).unwrap();
        assert_eq!(ws.get(), k);
    }
}

#[test]
fn configured_parameters_start_a_link_at_modulo_8_with_rej_and_no_compression() {
    let configured = Configured {
        window_size: Mod8Window::new(2).unwrap(),
        max_info_len: NonZeroU16::new(128).unwrap(),
        t1: T1::new(Duration::from_secs(7)).unwrap(),
        t2: Duration::from_millis(250),
        t3: Duration::from_secs(60),
        n2: N2::new(3).unwrap(),
        retries_restart: RetriesRestart::OnProgress,
        xid_retries: 2,
        compression: false,
    };
    assert_eq!(
        NegotiatedParams::from(configured),
        NegotiatedParams {
            recovery: Recovery::new(RejectMode::Rej, WindowSize::new(2, Modulus::Mod8).unwrap()),
            max_info_len: 128,
            ack_timeout: Duration::from_secs(7),
            resp_delay: Duration::from_millis(250),
            idle_timeout: Some(Duration::from_secs(60)),
            max_retries: 3,
            retries_restart: RetriesRestart::OnProgress,
            xid_max_retries: 2,
            compression: Compression::Off,
        }
    );
    assert_eq!(
        NegotiatedParams::from(Configured::default()),
        NegotiatedParams::v2_0_defaults(),
        "the defaults are the v2.0 defaults"
    );
}

#[test]
fn window_size_zero_rejected() {
    assert!(WindowSize::new(0, Modulus::Mod8).is_none());
    assert!(WindowSize::new(0, Modulus::Mod128).is_none());
}

#[test]
fn window_size_overflow_rejected() {
    assert!(WindowSize::new(8, Modulus::Mod8).is_none());
    assert!(WindowSize::new(128, Modulus::Mod128).is_none());
}

#[test]
fn window_size_valid_mod128() {
    assert!(WindowSize::new(127, Modulus::Mod128).is_some());
    assert!(WindowSize::new(1, Modulus::Mod128).is_some());
}

// --- NegotiatedParams v2.0 defaults ---

#[test]
fn v2_0_defaults_modulus_is_mod8() {
    assert_eq!(NegotiatedParams::v2_0_defaults().modulus(), Modulus::Mod8);
}

#[test]
fn v2_0_defaults_window_size_is_4() {
    assert_eq!(NegotiatedParams::v2_0_defaults().recovery.window_size().get(), 4);
}

#[test]
fn v2_0_defaults_max_info_len_is_256() {
    assert_eq!(NegotiatedParams::v2_0_defaults().max_info_len(), 256);
}

#[test]
fn v2_0_defaults_reject_mode_is_rej() {
    assert_eq!(NegotiatedParams::v2_0_defaults().recovery.reject_mode(), RejectMode::Rej);
}

#[test]
fn v2_0_defaults_max_retries_is_10() {
    assert_eq!(NegotiatedParams::v2_0_defaults().max_retries, 10);
}

// --- Connected initial state ---

#[test]
fn connected_initial_sequences_are_zero() {
    let conn = default_connected();
    assert_eq!(conn.vs().value(), 0);
    assert_eq!(conn.windows.rx.vr().value(), 0);
    assert_eq!(conn.va().value(), 0);
    assert_eq!(conn.modulus(), Modulus::Mod8);
    assert_eq!(conn.reject_mode, RejectMode::Rej);
}

#[test]
fn connected_initial_flags_are_clear() {
    let conn = default_connected();
    assert!(!conn.flow.contains(Busy::TX));
    assert!(!conn.flow.contains(Busy::RX));
    assert!(!conn.conditions.ack_pending);
    assert_ne!(conn.conditions.rejected, Rejected::Rej);
    assert!(!conn.srej_enabled());
    assert_eq!(conn.conditions.retry_count, 0);
}

#[test]
fn connected_initial_pending_empty() {
    let conn = default_connected();
    assert!(conn.windows.tx.outstanding() == 0);
}

#[test]
fn connected_initial_mod128_srej() {
    let conn = Connected::initial(Recovery::new(
        RejectMode::Srej,
        WindowSize::new(32, Modulus::Mod128).unwrap(),
    ));
    assert_eq!(conn.modulus(), Modulus::Mod128);
    assert_eq!(conn.reject_mode, RejectMode::Srej);
    assert!(conn.srej_enabled());
}

// --- TimerId ---

#[test]
fn timer_id_display() {
    assert_eq!(TimerId::T1.to_string(), "T1");
    assert_eq!(TimerId::T2.to_string(), "T2");
    assert_eq!(TimerId::T3.to_string(), "T3");
}

// --- ErrorCode ---

#[test]
fn error_code_display_includes_letter() {
    // Verify every variant has a display string starting with its letter.
    let codes = [
        (ErrorCode::A, "A:"),
        (ErrorCode::B, "B:"),
        (ErrorCode::C, "C:"),
        (ErrorCode::D, "D:"),
        (ErrorCode::E, "E:"),
        (ErrorCode::F, "F:"),
        (ErrorCode::G, "G:"),
        (ErrorCode::H, "H:"),
        (ErrorCode::I, "I:"),
        (ErrorCode::J, "J:"),
        (ErrorCode::K, "K:"),
        (ErrorCode::L, "L:"),
        (ErrorCode::M, "M:"),
        (ErrorCode::N, "N:"),
        (ErrorCode::O { octets: 257, limit: 256 }, "O:"),
        (ErrorCode::P, "P:"),
        (ErrorCode::Q, "Q:"),
        (ErrorCode::R, "R:"),
        (ErrorCode::S, "S:"),
        (ErrorCode::T, "T:"),
        (ErrorCode::U, "U:"),
        (ErrorCode::V, "V:"),
    ];
    for (code, prefix) in &codes {
        assert!(
            code.to_string().starts_with(prefix),
            "{code:?} display should start with {prefix}"
        );
    }
}

#[test]
fn terminal_error_codes() {
    // G, H, I, T, U, V are terminal — they accompany transitions
    // to Disconnected.
    for code in [ErrorCode::G, ErrorCode::H, ErrorCode::I, ErrorCode::T, ErrorCode::U, ErrorCode::V]
    {
        assert!(code.is_terminal(), "{code:?} should be terminal");
    }

    // And each says how it ended the link, so nobody has to guess.
    for code in [ErrorCode::G, ErrorCode::H, ErrorCode::I, ErrorCode::T, ErrorCode::U] {
        assert_eq!(code.fatal(), Some(Fatal::RetriesExhausted), "{code:?}");
    }
    assert_eq!(ErrorCode::V.fatal(), Some(Fatal::NoMachine));
}

#[test]
fn recoverable_error_codes() {
    // All other codes are recoverable — the link stays connected.
    for code in [
        ErrorCode::A,
        ErrorCode::B,
        ErrorCode::C,
        ErrorCode::D,
        ErrorCode::E,
        ErrorCode::F,
        ErrorCode::J,
        ErrorCode::K,
        ErrorCode::L,
        ErrorCode::M,
        ErrorCode::N,
        ErrorCode::O { octets: 257, limit: 256 },
        ErrorCode::P,
        ErrorCode::Q,
        ErrorCode::R,
        ErrorCode::S,
    ] {
        assert!(!code.is_terminal(), "{code:?} should be recoverable");
        assert_eq!(code.fatal(), None, "{code:?}");
    }
}

#[test]
fn indication_terminal_variants() {
    let id = id("NJ7P");
    assert!(Indication::Disconnect { remote: id }.is_terminal());
    assert!(Indication::NoLink { remote: id }.is_terminal());
    assert!(Indication::DisconnectConfirm.is_terminal());
    assert!(Indication::ConnectRefused.is_terminal());
    for code in [ErrorCode::G, ErrorCode::H, ErrorCode::I, ErrorCode::T, ErrorCode::U, ErrorCode::V]
    {
        assert!(Indication::Error { code }.is_terminal(), "{code:?}");
    }
}

#[test]
fn indication_non_terminal_variants() {
    assert!(!Indication::ConnectConfirm.is_terminal());
    assert!(!Indication::Error { code: ErrorCode::F }.is_terminal());
    assert!(!Indication::Error { code: ErrorCode::J }.is_terminal());
    assert!(!Indication::UnitData { data: Bytes::from_static(b"x") }.is_terminal());
}

// --- Disconnected transitions ---

fn ui_frame(poll: bool, data: &[u8]) -> Frame {
    Frame::command_u(
        id("NJ7P"),
        id("N7LEM"),
        Unnumbered::Ui(Pid::NoLayer3),
        if poll { Poll::Poll } else { Poll::NoPoll },
    )
    .with_info(Bytes::copy_from_slice(data))
}

#[test]
fn a_call_to_an_unknown_station_asks_before_it_connects() {
    // The 2017 revision of 6.3.2: parameter negotiation happens
    // before the connection is made.  So a call under auto opens
    // with the XID, not with a SABM(E), and nothing is committed to
    // until the answer comes back.
    let mut ctx = link_context();
    let t1 = ctx.timing.t1();
    let ConnectRequestResult::Xid(state, effects) = Disconnected.on_connect_request(&mut ctx)
    else {
        panic!("auto negotiates first");
    };
    assert_eq!(state, XidSent::new(Order::Figure));

    // XID P=1, command (dst C=1, src C=0), holding what we can do.
    let [ref frame] = effects.transmit[..] else {
        panic!("expected Send");
    };
    assert_eq!(*frame.dst_id(), ctx.remote_id);
    assert_eq!(*frame.src_id(), ctx.local_id);
    assert_eq!(frame.command_response(), CommandResponse::Command);
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Xid, poll_final: PollFinal::Poll(Poll::Poll) }
    );
    let said = super::super::xid::XidParams::parse(frame.info()).unwrap();
    assert!(said.supports_mod128(), "we say we can do modulo 128");

    // Waited for as long as an XID and its answer take on this
    // channel, not as long as a longest frame: T1 is what data
    // costs, and this is a question whose failure costs a
    // capability.
    let Some(TimerChange::Start(waited)) = effects.timers.t1 else {
        panic!("T1 runs on the XID");
    };
    assert_eq!(
        waited,
        Duration::from_millis(1140),
        "48 octets both ways at 1200 baud, and the peer's 500 ms"
    );
    assert!(waited < t1 / 2, "and it is a fraction of T1: {waited:?}");
}

#[test]
fn connect_request_v20_sends_sabm() {
    let mut ctx = link_context();
    ctx.version = Version::V20;
    let ConnectRequestResult::Sabm(state, effects) = Disconnected.on_connect_request(&mut ctx)
    else {
        panic!("v20 opens with SABM");
    };

    assert_eq!(state, SabmSent::new());
    let [ref frame] = effects.transmit[..] else {
        panic!("expected Send");
    };
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) }
    );
}

#[test]
fn connect_request_v20_plus_sends_sabme() {
    let mut ctx = link_context();
    ctx.version = Version::V20Plus;
    let ConnectRequestResult::Sabme(state, effects) = Disconnected.on_connect_request(&mut ctx)
    else {
        panic!("v20+ opens with SABME");
    };

    assert_eq!(state, SabmeSent::new());
    let [ref frame] = effects.transmit[..] else {
        panic!("expected Send");
    };
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Sabme, poll_final: PollFinal::Poll(Poll::Poll) }
    );
}

#[test]
fn v20_plus_asks_a_station_that_answers_no_xid_nothing() {
    // Linux net/ax25 takes a SABME and would answer an XID with DM,
    // so v20+ sends none: the SABME, its UA, and the link is up.
    let mut ctx = link_context();
    ctx.version = Version::V20Plus;
    let ConnectRequestResult::Sabme(state, effects) = Disconnected.on_connect_request(&mut ctx)
    else {
        panic!("v20+ opens with SABME");
    };
    let [ref frame] = effects.transmit[..] else {
        panic!("expected Send");
    };
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Sabme, poll_final: PollFinal::Poll(Poll::Poll) }
    );

    let ua = Frame::response_u(ctx.local_id, ctx.remote_id, Unnumbered::Ua, Final::Final);
    let (mut connected, effects) = up(state.on_ua(&mut ctx, &ua));
    assert_eq!(connected.modulus(), Modulus::Mod128);
    assert_eq!(connected.windows.tx.take_frames(), vec![], "no XID follows the UA");
    assert_eq!(effects.indications, vec![Indication::ConnectConfirm]);
}

#[test]
fn disconnected_on_sabm() {
    let mut ctx = link_context();
    let t3 = ctx.params.idle_timeout;
    let remote = ctx.remote_id;
    let (mut state, effects) =
        Disconnected.on_sabm(&mut ctx, &remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll));

    // Connected in mod-8 mode
    assert_eq!(state.vs().value(), 0);
    assert_eq!(state.windows.rx.vr().value(), 0);
    assert_eq!(state.va().value(), 0);
    assert_eq!(state.modulus(), Modulus::Mod8);
    assert_eq!(state.reject_mode, RejectMode::Rej);

    // Context updated to mod-8
    assert_eq!(ctx.params.modulus(), Modulus::Mod8);

    // UA F=1 (copies P=1), response (dst C=0, src C=1)
    let frames = state.windows.tx.take_frames();
    assert_eq!(frames.len(), 1);
    let ua = &frames[0];
    assert_eq!(ua.command_response(), CommandResponse::Response);
    assert_eq!(
        ua.control(),
        ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Final(Final::Final) }
    );

    assert_eq!(effects.timers, Timers::start(TimerId::T3, t3));
    assert_eq!(effects.indications, vec![Indication::Connect { remote }]);
}

#[test]
fn disconnected_on_sabme() {
    let mut ctx = link_context();
    let (mut state, effects) =
        Disconnected.on_sabme(&mut ctx, &remote_to_local::u_command(Unnumbered::Sabme, Poll::Poll));

    assert_eq!(state.modulus(), Modulus::Mod128);
    assert_eq!(state.vs().value(), 0);
    assert_eq!(ctx.params.modulus(), Modulus::Mod128);

    let frames = state.windows.tx.take_frames();
    assert_eq!(frames.len(), 1);
    assert_eq!(
        frames[0].control(),
        ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Final(Final::Final) }
    );
    assert_eq!(effects.indications, vec![Indication::Connect { remote: ctx.remote_id }]);
}

#[test]
fn a_bare_sabm_or_sabme_starts_the_parameters_over() {
    for (kind, modulus) in [(Unnumbered::Sabm, Modulus::Mod8), (Unnumbered::Sabme, Modulus::Mod128)]
    {
        let mut ctx = link_context();
        ctx.params = ctx.params.with_compression(true);
        ctx.params.max_info_len = 64;
        let sabm = remote_to_local::u_command(kind, Poll::Poll);
        let _ = match kind {
            Unnumbered::Sabm => Disconnected.on_sabm(&mut ctx, &sabm),
            _ => Disconnected.on_sabme(&mut ctx, &sabm),
        };
        assert!(!ctx.compression(), "{kind:?}");
        assert_eq!(ctx.params.max_info_len, 256, "{kind:?}");
        assert_eq!(ctx.params.modulus(), modulus);
    }
}

#[test]
fn disconnected_on_disc() {
    let ctx = link_context();
    let (state, effects) = Disconnected
        .answer_command(&ctx, &remote_to_local::u_command(Unnumbered::Disc, Poll::Poll));

    assert_eq!(state, Disconnected);

    // DM F=1 (copies P=1), response
    let [ref dm] = effects.transmit[..] else {
        panic!("expected Send");
    };
    assert_eq!(dm.command_response(), CommandResponse::Response);
    assert_eq!(
        dm.control(),
        ControlField::U { kind: UnnumberedKind::Dm, poll_final: PollFinal::Final(Final::Final) }
    );
}

#[test]
fn disconnected_on_disc_p0() {
    let ctx = link_context();
    let (_, effects) = Disconnected
        .answer_command(&ctx, &remote_to_local::u_command(Unnumbered::Disc, Poll::NoPoll));

    let [ref dm] = effects.transmit[..] else {
        panic!("expected Send");
    };
    assert_eq!(
        dm.control(),
        ControlField::U { kind: UnnumberedKind::Dm, poll_final: PollFinal::Final(Final::NotFinal) }
    );
}

#[test]
fn disconnected_on_ui_delivers_payload() {
    let ctx = link_context();
    let (state, effects) = Disconnected.on_ui(&ctx, &ui_frame(false, b"hello"));

    assert_eq!(state, Disconnected);
    assert!(effects.transmit.is_empty());
    assert_eq!(
        effects.indications,
        vec![Indication::UnitData { data: Bytes::from_static(b"hello") }]
    );
}

#[test]
fn disconnected_on_ui_p1_also_sends_dm() {
    let ctx = link_context();
    let (_, effects) = Disconnected.on_ui(&ctx, &ui_frame(true, b"poll"));

    assert_eq!(
        effects.indications,
        vec![Indication::UnitData { data: Bytes::from_static(b"poll") }]
    );

    let [ref dm] = effects.transmit[..] else {
        panic!("expected Send");
    };
    assert_eq!(
        dm.control(),
        ControlField::U { kind: UnnumberedKind::Dm, poll_final: PollFinal::Final(Final::Final) }
    );
}

// --- SabmSent and SabmeSent transitions ---

fn ua_frame() -> Frame {
    remote_to_local::u_command(Unnumbered::Ua, Poll::Poll)
}

fn dm_frame() -> Frame {
    remote_to_local::u_command(Unnumbered::Dm, Poll::Poll)
}

#[test]
fn awaiting_mod128_on_ua_connects() {
    let mut ctx = link_context().with_version(Version::V20Plus);
    let state = SabmeSent::new();
    let (mut connected, effects) = up(state.on_ua(&mut ctx, &ua_frame()));

    assert_eq!(connected.modulus(), Modulus::Mod128);
    assert_eq!(connected.vs().value(), 0);
    assert_eq!(connected.windows.rx.vr().value(), 0);
    assert_eq!(ctx.params.modulus(), Modulus::Mod128);

    // The UA is the whole of it.  Whatever was to be negotiated
    // was negotiated before the SABME went out, so nothing is
    // asked here and the link is up at once.
    assert_eq!(connected.windows.tx.take_frames(), vec![]);
    assert_eq!(effects.timers, all_acknowledged(&ctx));
    assert_eq!(effects.indications, vec![Indication::ConnectConfirm]);
}

#[test]
fn awaiting_mod8_on_ua_connects() {
    let mut ctx = link_context();
    let state = SabmSent { retry_count: 2, ..SabmSent::new() };
    let (connected, effects) = up(state.on_ua(&mut ctx, &ua_frame()));

    assert_eq!(connected.modulus(), Modulus::Mod8);
    assert_eq!(connected.reject_mode, RejectMode::Rej);
    assert_eq!(effects.timers, all_acknowledged(&ctx));
    assert_eq!(effects.indications, vec![Indication::ConnectConfirm]);
}

/// The effects of a call refused, which is what `result` must be.
fn refused_call(result: ConnectRequestResult) -> Effects {
    let ConnectRequestResult::Refused(Disconnected, effects) = result else {
        panic!("the call is refused");
    };
    effects
}

#[test]
fn a_dm_or_frmr_to_our_sabme_is_the_peer_refusing_the_call() {
    let ctx = link_context();

    // Nothing falls back here.  Either the XID response said this
    // station takes a SABME, so a DM to one refuses the call rather
    // than the version, or the operator said v20+ and was wrong.
    let effects = refused_call(SabmeSent::new().on_dm(&ctx, &dm_frame()));
    assert_eq!(
        effects,
        Effects {
            transmit: Vec::new(),
            timers: Timers::stop(TimerId::T1),
            indications: vec![Indication::Disconnect { remote: ctx.remote_id }],
            round_trip: RoundTrip::None,
        }
    );

    // LinBPQ says it with FRMR where the specification has DM, and
    // it refuses the same thing.
    let frmr = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Frmr, Final::Final);
    let from_frmr = refused_call(SabmeSent::new().on_frmr(&ctx, &frmr));
    assert_eq!(from_frmr, effects, "the same answer, said another way");

    // And a peer that will not take a SABM has refused it too.
    let _ = refused_call(SabmSent::new().on_frmr(&ctx, &frmr));
}

#[test]
fn a_dm_to_our_sabm_is_the_peer_refusing() {
    let ctx = link_context();
    let state = SabmSent::new();

    // The peer said no.  That is a disconnect the peer began, not
    // a timeout: nothing more is sent and T1 stops.
    let effects = refused_call(state.on_dm(&ctx, &dm_frame()));

    assert_eq!(
        effects,
        Effects {
            transmit: Vec::new(),
            timers: Timers::stop(TimerId::T1),
            indications: vec![Indication::Disconnect { remote: ctx.remote_id }],
            round_trip: RoundTrip::None,
        }
    );
}

#[test]
fn awaiting_t1_retries_when_under_n2() {
    let mut ctx = link_context();
    let t1 = ctx.timing.t1();
    let state = SabmeSent::new();
    let result = state.on_t1_expired(&mut ctx);

    let Retry::Again(next, effects) = result else {
        panic!("expected Retry");
    };
    assert_eq!(next.retry_count, 1);

    let [ref frame] = effects.transmit[..] else {
        panic!("expected Send");
    };
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Sabme, poll_final: PollFinal::Poll(Poll::Poll) }
    );
    assert_eq!(effects.timers, Timers::start(TimerId::T1, t1));
}

#[test]
fn a_silent_peer_costs_xid_commands_and_then_a_tentative_sabme() {
    // A station that answers nothing is not a station that refuses,
    // so under auto it is asked with a tentative SABME, as after a DM.
    // The XIDs are what asking cost.
    let mut ctx = link_context();
    let mut state = XidSent::new(Order::Figure);
    for _ in 0..ctx.params.xid_max_retries {
        let XidSentT1Result::Retry(next, effects) = state.on_t1_expired(&mut ctx) else {
            panic!("expected another XID");
        };
        let [ref frame] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert_eq!(
            frame.control(),
            ControlField::U { kind: UnnumberedKind::Xid, poll_final: PollFinal::Poll(Poll::Poll) }
        );
        state = next;
    }

    let XidSentT1Result::Asked(ConnectRequestResult::SabmeTried(next, effects)) =
        state.on_t1_expired(&mut ctx)
    else {
        panic!("expected the tentative SABME");
    };
    assert_eq!(next, SabmeTried::new());
    assert_eq!(ctx.params, NegotiatedParams::defaults_at(Modulus::Mod128));
    let [ref frame] = effects.transmit[..] else {
        panic!("expected Send");
    };
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Sabme, poll_final: PollFinal::Poll(Poll::Poll) }
    );
}

#[test]
fn a_silent_peer_the_operator_called_v22_is_a_failed_call() {
    let mut ctx = link_context();
    ctx.version = Version::V22;
    let state = XidSent { retry_count: ctx.params.xid_max_retries, ..XidSent::new(Order::Figure) };
    let XidSentT1Result::GiveUp(next, effects) = state.on_t1_expired(&mut ctx) else {
        panic!("v22 does not settle for less");
    };
    assert_eq!(next, Disconnected);
    assert_eq!(effects.indications, vec![Indication::Error { code: ErrorCode::G }]);
}

/// Linux net/ax25 has no XID code at all and JNOS2 answers XID only
/// on a link it has, and both answer DM, which says only that the
/// station has no link: it is asked with a tentative SABME, at the
/// defaults for modulo 128.
#[test]
fn a_dm_to_our_xid_asks_with_a_tentative_sabme() {
    let mut ctx = link_context();
    let dm = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Dm, Final::Final);
    let result = XidSent::new(Order::Figure).on_dm(&mut ctx, &dm);
    let ConnectRequestResult::SabmeTried(next, effects) = result else {
        panic!("expected the tentative SABME");
    };
    assert_eq!(next, SabmeTried::new());
    assert_eq!(ctx.params, NegotiatedParams::defaults_at(Modulus::Mod128));
    assert_eq!(
        effects,
        Effects {
            transmit: vec![Frame::command_u(
                ctx.remote_id,
                ctx.local_id,
                Unnumbered::Sabme,
                Poll::Poll
            )],
            timers: Timers::start(TimerId::T1, ctx.timing.t1()),
            ..Effects::EMPTY
        }
    );
}

/// The SABM a refused negotiation leaves, and nothing else, at the
/// default set's modulo 8.
fn assert_sabm_follows(result: ConnectRequestResult, ctx: &LinkContext) {
    let ConnectRequestResult::Sabm(next, effects) = result else {
        panic!("expected the SABM");
    };
    assert_eq!(next, SabmSent::new());
    assert_eq!(ctx.params.modulus(), Modulus::Mod8);
    let [ref frame] = effects.transmit[..] else {
        panic!("expected one frame");
    };
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) }
    );
}

fn frmr() -> Frame {
    Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Frmr, Final::Final)
}

/// LinBPQ reads the HDLC field most significant octet first and FRMRs
/// an XID that does not then offer modulo 8 and SREJ multiframe
/// (L2Code.c, ProcessXIDCommand), which is every XID in the figure's
/// order.  So an FRMR to ours is answered with one more, written its
/// way: 0x22 0xAC 0x84 is the four bits always at one, SREJ, modulo 8
/// and 128 and SREJ multiframe.
#[test]
fn an_frmr_to_our_xid_asks_once_more_in_linbpqs_order() {
    let mut ctx = link_context();
    let result = XidSent::new(Order::Figure).on_frmr(&mut ctx, &frmr());
    let ConnectRequestResult::Xid(next, effects) = result else {
        panic!("another XID");
    };
    assert_eq!(next, XidSent::new(Order::Reversed));
    let [ref xid] = effects.transmit[..] else {
        panic!("one XID");
    };
    assert_eq!(
        xid.control(),
        ControlField::U { kind: UnnumberedKind::Xid, poll_final: PollFinal::Poll(Poll::Poll) }
    );
    assert_eq!(
        xid.info()[..],
        [
            0x82, 0x80, 0x00, 0x1B, //
            0x02, 0x02, 0x21, 0x00, //
            0x03, 0x03, 0x22, 0xAC, 0x86, //
            0x06, 0x04, 0x00, 0x00, 0x08, 0x00, //
            0x08, 0x01, 0x04, //
            0x09, 0x04, 0x00, 0x00, 0x0B, 0xB8, //
            0x0A, 0x01, 0x0A,
        ]
    );
}

/// An FRMR to the XID in LinBPQ's order is a station older than v2.2:
/// the connection is made with SABM.
#[test]
fn an_frmr_to_the_second_xid_makes_the_v2_0_connection() {
    let mut ctx = link_context();
    let result = XidSent::new(Order::Reversed).on_frmr(&mut ctx, &frmr());
    assert_sabm_follows(result, &ctx);
}

#[test]
fn an_xid_response_that_agrees_to_mod_128_makes_the_v2_2_connection() {
    let mut ctx = link_context();
    let peer = super::super::xid::XidParams::capabilities(&ctx.params, true);
    let mut answer = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Xid, Final::Final);
    answer = answer.with_info(Bytes::from(peer.encode()));

    let ConnectRequestResult::Sabme(next, effects) =
        XidSent::new(Order::Figure).on_xid_response(&mut ctx, &answer)
    else {
        panic!("both said modulo 128, so the connection is made with SABME");
    };
    assert_eq!(next, SabmeSent::new());
    assert_eq!(ctx.params.modulus(), Modulus::Mod128);
    let [ref frame] = effects.transmit[..] else {
        panic!("expected Send");
    };
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Sabme, poll_final: PollFinal::Poll(Poll::Poll) }
    );
}

#[test]
fn an_xid_response_that_asks_for_mod_8_makes_the_v2_0_connection() {
    // A v2.2 station may still want modulo 8, and what both agree
    // to is what the link is made with.
    let mut ctx = link_context();
    let peer = super::super::xid::XidParams::capabilities(&ctx.params, false);
    let mut answer = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Xid, Final::Final);
    answer = answer.with_info(Bytes::from(peer.encode()));

    let ConnectRequestResult::Sabm(next, _) =
        XidSent::new(Order::Figure).on_xid_response(&mut ctx, &answer)
    else {
        panic!("modulo 8 is what they agreed to");
    };
    assert_eq!(next, SabmSent::new());
    assert_eq!(ctx.params.modulus(), Modulus::Mod8);
}

#[test]
fn awaiting_t1_gives_up_at_n2() {
    let mut ctx = link_context();
    let state = SabmeSent { retry_count: ctx.params.max_retries, ..SabmeSent::new() };
    let result = state.on_t1_expired(&mut ctx);

    let Retry::GiveUp(next, effects) = result else {
        panic!("expected GiveUp");
    };
    assert_eq!(next, Disconnected);
    assert_eq!(effects.indications, vec![Indication::Error { code: ErrorCode::G }]);
}

// --- AwaitingRelease transitions ---

#[test]
fn awaiting_release_answered_confirms_the_release() {
    let mut ctx = link_context();
    let Released::Down(next, effects) = AwaitingRelease::new().released(&mut ctx) else {
        panic!("expected the release confirmed");
    };
    assert_eq!(next, Disconnected);
    assert_eq!(effects.timers, Timers::stop(TimerId::T1));
    assert_eq!(effects.indications, vec![Indication::DisconnectConfirm]);
}

#[test]
fn awaiting_release_t1_retries() {
    let ctx = link_context();
    let t1 = ctx.timing.t1();
    let state = AwaitingRelease::new();
    let result = state.on_t1_expired(&ctx);

    let Retry::Again(next, effects) = result else {
        panic!("expected Retry");
    };
    assert_eq!(next.retry_count, 1);

    let [ref disc] = effects.transmit[..] else {
        panic!("expected Send");
    };
    assert_eq!(
        disc.control(),
        ControlField::U { kind: UnnumberedKind::Disc, poll_final: PollFinal::Poll(Poll::Poll) }
    );
    assert_eq!(effects.timers, Timers::start(TimerId::T1, t1));
}

#[test]
fn awaiting_release_t1_gives_up() {
    let ctx = link_context();
    let state = AwaitingRelease { retry_count: ctx.params.max_retries, ..AwaitingRelease::new() };
    let result = state.on_t1_expired(&ctx);

    let Retry::GiveUp(next, effects) = result else {
        panic!("expected GiveUp");
    };
    assert_eq!(next, Disconnected);
    assert_eq!(effects.indications, vec![Indication::Error { code: ErrorCode::H }]);
}

// --- Connected I-frame send/receive ---

/// An I-frame from the peer that polls: it wants an answer now.
fn poll_i_frame(ns: u8, nr: u8, data: &[u8]) -> Frame {
    Frame::command_i(
        id("NJ7P"),
        id("N7LEM"),
        Seq::new(ns, Modulus::Mod8).unwrap(),
        Seq::new(nr, Modulus::Mod8).unwrap(),
        Poll::Poll,
        Pid::NoLayer3,
        Bytes::copy_from_slice(data),
    )
}

fn one_frame(conn: &mut Connected) -> Frame {
    let frames = conn.take_frames();
    assert_eq!(frames.len(), 1);
    frames.into_iter().next().unwrap()
}

fn is_supervisory(frame: &Frame, kind: SupervisoryKind) -> bool {
    matches!(frame.control(), ControlField::S { kind: sent, .. } if sent == kind)
}

fn inbound_i_frame(ns: u8, nr: u8, data: &[u8]) -> Frame {
    Frame::command_i(
        id("NJ7P"),
        id("N7LEM"),
        Seq::new(ns, Modulus::Mod8).unwrap(),
        Seq::new(nr, Modulus::Mod8).unwrap(),
        Poll::NoPoll,
        urf_protocol::ax25::Pid::NoLayer3,
        Bytes::copy_from_slice(data),
    )
}

#[test]
fn connected_send_i_frame() {
    let ctx = link_context();
    let mut conn = default_connected();
    let _effects = conn
        .on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"hello"))
        .unwrap();

    // I-frame: N(S)=0, N(R)=0, command, P=0
    let frame = one_frame(&mut conn);
    assert_eq!(frame.command_response(), CommandResponse::Command);
    assert_eq!(
        frame.control(),
        ControlField::I {
            ns: Seq::new(0, Modulus::Mod8).unwrap(),
            nr: Seq::new(0, Modulus::Mod8).unwrap(),
            poll: Poll::NoPoll,
        }
    );
    assert_eq!(&frame.info()[..], b"hello");
}

#[test]
fn connected_send_increments_vs() {
    let ctx = link_context();
    let mut conn = default_connected();
    let _ =
        conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"first"));
    assert_eq!(conn.vs().value(), 1);

    let _ = conn.on_data_request(
        &ctx,
        urf_protocol::ax25::Pid::NoLayer3,
        Bytes::from_static(b"second"),
    );
    assert_eq!(conn.vs().value(), 2);
}

#[test]
fn connected_send_starts_t1() {
    let ctx = link_context();
    let mut conn = default_connected();
    let effects = conn
        .on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"data"))
        .unwrap();

    assert!(matches!(effects.timers.t1, Some(TimerChange::Start(_))));
}

#[test]
fn connected_send_window_full() {
    // Send window capacity = tx_window ring buffer size.
    let mut ctx = link_context();
    ctx.params.recovery =
        Recovery::new(RejectMode::Rej, WindowSize::new(2, Modulus::Mod8).unwrap());
    let mut conn = Connected::initial(Recovery::new(
        RejectMode::Rej,
        WindowSize::new(2, Modulus::Mod8).unwrap(),
    ));

    // Fill the send window (2 frames per ctx.params.recovery.window_size()).
    assert!(
        conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"one"))
            .is_ok()
    );
    assert!(
        conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"two"))
            .is_ok()
    );

    // Window full — third send returns None.
    assert!(
        conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"three"))
            .is_err()
    );
}

#[test]
fn connected_receive_i_frame() {
    let ctx = link_context();
    let mut conn = default_connected();
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"payload")));

    // Data leaves through the window, which is where it is now.
    let (_pid, data) = conn.windows.rx.take_next().expect("frame should be in window");
    assert_eq!(data, Bytes::from_static(b"payload"));
    assert!(conn.conditions.ack_pending, "the peer is owed word of a frame we have, read or not");
}

#[test]
fn connected_receive_out_of_sequence() {
    let ctx = link_context();
    let mut conn = default_connected();

    // Expect N(S)=0, receive N(S)=2 — out of sequence.
    let effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(2, 0, b"skipped")));

    // REJ sent with N(R)=V(R)=0.
    let frame = one_frame(&mut conn);
    assert_eq!(
        frame.control(),
        ControlField::S {
            kind: SupervisoryKind::Rej,
            nr: Seq::new(0, Modulus::Mod8).unwrap(),
            poll_final: PollFinal::Final(Final::NotFinal),
        }
    );

    // V(R) unchanged.
    assert_eq!(conn.windows.rx.vr().value(), 0);

    // No data delivered.
    assert!(effects.indications.is_empty());
}

#[test]
fn a_window_past_half_the_modulus_files_nothing_ahead_and_a_stale_copy_never_takes_a_later_frames_place()
 {
    let ctx = link_context();
    let mut conn = Connected::initial(Recovery::new(
        RejectMode::Rej,
        WindowSize::new(7, Modulus::Mod8).unwrap(),
    ));
    for (ns, text) in [(0u8, &b"0"[..]), (1, b"1")] {
        let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(ns, 0, text)));
        assert_eq!(conn.windows.rx.take_next().map(|(_, d)| d), Some(Bytes::from_static(text)));
    }
    assert_eq!(conn.windows.rx.vr().value(), 2);

    // A copy of N(S)=0 again, two behind: at k = 7 it looks six
    // ahead as well, so it is not filed; REJ says where we are.
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"0 again")));
    assert_eq!(conn.windows.rx.occupancy(), 0, "a stale copy is not filed ahead");
    let frames = conn.take_frames();
    assert_eq!(frames.len(), 1);
    assert_eq!(
        frames[0].control(),
        ControlField::S {
            kind: SupervisoryKind::Rej,
            nr: Seq::new(2, Modulus::Mod8).unwrap(),
            poll_final: PollFinal::Final(Final::NotFinal),
        }
    );

    // A frame one ahead is just as ambiguous at this window: not
    // filed either, and the reject exception stands until V(R)
    // moves on.
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(3, 0, b"3")));
    assert_eq!(conn.windows.rx.occupancy(), 0);
    assert!(conn.take_frames().is_empty());

    // The frame we wanted arrives and is delivered; the stale
    // copy's data is nowhere in what the session reads.
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(2, 0, b"2")));
    assert_eq!(conn.windows.rx.take_next().map(|(_, d)| d), Some(Bytes::from_static(b"2")));
    assert_eq!(conn.windows.rx.take_next(), None);
    assert_eq!(conn.windows.rx.vr().value(), 3);
}

#[test]
fn a_window_within_half_the_modulus_still_files_a_frame_ahead() {
    let ctx = link_context();
    let mut conn = default_connected();
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(3, 0, b"3")));
    assert_eq!(conn.windows.rx.occupancy(), 1, "three ahead at k = 4 is unambiguous");
    assert_eq!(conn.windows.rx.vr().value(), 0);
}

#[test]
fn connected_receive_updates_va() {
    let ctx = link_context();
    let mut conn = default_connected();

    // Send two frames so V(S)=2.
    let _ = conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"a"));
    let _ = conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"b"));
    assert_eq!(conn.vs().value(), 2);
    assert_eq!(conn.va().value(), 0);

    assert_eq!(conn.windows.tx.outstanding() as usize, 2);

    // Receive I-frame with N(R)=2 — peer acks both our frames.
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 2, b"reply")));
    assert_eq!(conn.va().value(), 2);
    // Acknowledged frames drained from pending queue.
    assert!(conn.windows.tx.outstanding() == 0);
}

#[test]
fn connected_rr_drains_pending() {
    let ctx = link_context();
    let mut conn = default_connected();
    let _ = conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"a"));
    let _ = conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"b"));
    let _ = conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"c"));
    assert_eq!(conn.windows.tx.outstanding() as usize, 3);

    // RR N(R)=2 — acks frames 0 and 1, frame 2 still pending.
    let _ = conn.on_s_frame(&ctx, SFrame::of(&inbound_s_frame(SupervisoryKind::Rr, 2, false)));
    assert_eq!(conn.va().value(), 2);
    assert_eq!(conn.windows.tx.outstanding() as usize, 1);
    assert_eq!(&conn.windows.tx.pending_data(0).unwrap()[..], b"c");
}

#[test]
fn pending_ns_derived_from_position() {
    // After removing ns from PendingIframe, the sequence number
    // is derived from va + index.  Verify this after partial ack.
    let ctx = link_context();
    let mut conn = default_connected();

    // Send 4 frames: N(S) = 0, 1, 2, 3.
    for msg in [b"a", b"b", b"c", b"d"] {
        let _ = conn
            .on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(msg))
            .unwrap();
    }
    assert_eq!(conn.windows.tx.outstanding() as usize, 4);

    // Ack first 2: V(A) advances to 2.
    let _ = conn.on_s_frame(&ctx, SFrame::of(&inbound_s_frame(SupervisoryKind::Rr, 2, false)));
    assert_eq!(conn.va().value(), 2);
    assert_eq!(conn.windows.tx.outstanding() as usize, 2);

    // Remaining frames have N(S) = 2 and 3 (derived from va + index).
    assert_eq!(conn.windows.tx.pending_ns(0).value(), 2);
    assert_eq!(conn.windows.tx.pending_ns(1).value(), 3);
    assert_eq!(&conn.windows.tx.pending_data(0).unwrap()[..], b"c");
    assert_eq!(&conn.windows.tx.pending_data(1).unwrap()[..], b"d");
}

#[test]
fn i_frame_exceeding_max_info_len_error_o() {
    let ctx = link_context();
    let mut conn = default_connected();

    // max_info_len is 256 (v2.0 default). Send I-frame with 257 bytes.
    let oversized = vec![0xAA; 257];
    let effects = conn.on_i_frame(
        &ctx,
        IFrame::of(&inbound_i_frame_with_pid(0, 0, urf_protocol::ax25::Pid::NoLayer3, &oversized)),
    );

    // Error O: exceeds max length. Frame not inserted.
    let code = ErrorCode::O { octets: 257, limit: 256 };
    assert_eq!(effects.indications, vec![Indication::Error { code }]);
    assert!(conn.windows.rx.take_next().is_none(), "oversized frame should not be buffered");
}

#[test]
fn connected_receive_invalid_nr_is_error_j() {
    let ctx = link_context();
    let mut conn = default_connected();

    let effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 5, b"bad_nr")));

    assert_eq!(effects.indications, vec![Indication::Error { code: ErrorCode::J }]);
    assert_eq!(conn.va().value(), 0);
}

// --- Receive window integration ---

#[test]
fn recv_window_in_order_frame_inserts_no_data_indication() {
    // In-order I-frame goes into the receive window, NOT into
    // effects.indication.  Session pulls via take_next().
    let ctx = link_context();
    let mut conn = default_connected();

    let _effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"hello")));

    // Frame is in the window, which is how it is delivered.
    let (_pid, data) = conn.windows.rx.take_next().expect("frame should be in window");
    assert_eq!(data, Bytes::from_static(b"hello"));
    assert!(conn.conditions.ack_pending, "the peer is owed word of a frame we have, read or not");
}

#[test]
fn recv_window_out_of_order_buffered_rej() {
    // Out-of-order frame is buffered.  REJ sent for the gap.
    let ctx = link_context();
    let mut conn = default_connected();

    let _effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(1, 0, b"second")));

    // Frame buffered, not delivered (gap at 0).
    assert!(conn.windows.rx.take_next().is_none());
    // REJ sent.
    let frame = one_frame(&mut conn);
    assert_eq!(
        frame.control(),
        ControlField::S {
            kind: SupervisoryKind::Rej,
            nr: Seq::zero(Modulus::Mod8),
            poll_final: PollFinal::Final(Final::NotFinal),
        }
    );
    assert_eq!(conn.conditions.rejected, Rejected::Rej);
}

#[test]
fn the_frame_a_rej_asked_for_clears_the_exception_so_the_next_loss_is_rejected_too() {
    let ctx = link_context();
    let mut conn = default_connected();
    let rej = |nr| {
        Frame::response_s(
            ctx.remote_id,
            ctx.local_id,
            SupervisoryKind::Rej,
            Seq::new(nr, Modulus::Mod8).unwrap(),
            Final::NotFinal,
        )
    };

    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(1, 0, b"b")));
    assert_eq!(conn.take_frames(), vec![rej(0)]);

    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));
    assert_ne!(conn.conditions.rejected, Rejected::Rej);
    assert_eq!(conn.take_frames(), vec![]);

    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(3, 0, b"d")));
    assert_eq!(conn.take_frames(), vec![rej(2)]);
    assert_eq!(conn.conditions.rejected, Rejected::Rej);
}

/// The frame V(R) waits for is never answered with REJ, whatever gap
/// the frames buffered past it leave: that gap is the loss already
/// rejected, which the go-back-N retransmission in flight fills.
/// Rejecting it again for each frame of that retransmission sends the
/// peer back each time, and the link never goes quiet (urf-vrs).
#[test]
fn a_frame_in_sequence_is_not_rejected_though_a_gap_remains_past_it() {
    let ctx = link_context();
    let mut conn = default_connected();
    let rej = |nr| {
        Frame::response_s(
            ctx.remote_id,
            ctx.local_id,
            SupervisoryKind::Rej,
            Seq::new(nr, Modulus::Mod8).unwrap(),
            Final::NotFinal,
        )
    };

    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(2, 0, b"c")));
    assert_eq!(conn.take_frames(), vec![rej(0)]);

    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));
    assert_ne!(conn.conditions.rejected, Rejected::Rej);
    assert_eq!(conn.take_frames(), vec![]);
}

/// A frame out of sequence is rejected when no REJ stands, a copy of
/// one already buffered too: SDL C4.4c asks only whether N(S) is V(R).
#[test]
fn a_copy_of_a_buffered_frame_out_of_sequence_is_rejected_when_no_rej_stands() {
    let ctx = link_context();
    let mut conn = default_connected();
    let rej = |nr| {
        Frame::response_s(
            ctx.remote_id,
            ctx.local_id,
            SupervisoryKind::Rej,
            Seq::new(nr, Modulus::Mod8).unwrap(),
            Final::NotFinal,
        )
    };

    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(2, 0, b"c")));
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));
    let _ = conn.take_frames();

    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(2, 0, b"c")));
    assert_eq!(conn.take_frames(), vec![rej(1)]);
    assert_eq!(conn.conditions.rejected, Rejected::Rej);
}

#[test]
fn a_copy_below_vr_the_session_has_not_taken_is_answered_rr() {
    let ctx = link_context();
    let mut conn = default_connected();
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(1, 0, b"b")));
    let _ = conn.take_frames();

    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));
    assert_eq!(
        conn.take_frames(),
        vec![local_to_remote::s_response(SupervisoryKind::Rr, 2, Final::NotFinal)]
    );
    assert_ne!(conn.conditions.rejected, Rejected::Rej);
}

#[test]
fn a_polled_copy_below_vr_the_session_has_not_taken_draws_one_rr_final() {
    let ctx = link_context();
    let mut conn = default_connected();
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));
    let _ = conn.take_frames();

    let copy = poll_i_frame(0, 0, b"a");
    let _ = conn.on_i_frame(&ctx, IFrame::of(&copy));
    assert_eq!(
        conn.take_frames(),
        vec![local_to_remote::s_response(SupervisoryKind::Rr, 1, Final::Final)]
    );
    assert_ne!(conn.conditions.rejected, Rejected::Rej);
}

#[test]
fn the_copies_a_go_back_n_burst_resends_below_vr_draw_rr_not_rej() {
    let ctx = link_context();
    let mut conn = default_connected();
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(1, 0, b"b")));
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(2, 0, b"c")));
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));
    let _ = conn.take_frames();
    assert_ne!(conn.conditions.rejected, Rejected::Rej);

    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(1, 0, b"b")));
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(2, 0, b"c")));
    assert_eq!(
        conn.take_frames(),
        vec![local_to_remote::s_response(SupervisoryKind::Rr, 3, Final::NotFinal)]
    );
    assert_ne!(conn.conditions.rejected, Rejected::Rej);
}

#[test]
fn the_peers_rej_leaves_our_reject_exception_standing() {
    let ctx = link_context();
    let mut conn = default_connected();
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(1, 0, b"b")));
    let _ = conn.take_frames();

    let peers_rej = Frame::response_s(
        ctx.local_id,
        ctx.remote_id,
        SupervisoryKind::Rej,
        Seq::zero(Modulus::Mod8),
        Final::NotFinal,
    );
    let _ = conn.on_s_frame(&ctx, SFrame::of(&peers_rej));
    assert_eq!(conn.conditions.rejected, Rejected::Rej);

    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(2, 0, b"c")));
    assert_eq!(conn.take_frames(), vec![]);
}

#[test]
fn recv_window_below_low_sends_rr() {
    // N(S) below low (already consumed) → RR(low).
    let ctx = link_context();
    let mut conn = default_connected();

    // Insert and consume frame 0 to advance low to 1.
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"first")));
    conn.windows.rx.take_next();

    // Now frame 0 arrives again (retransmit).
    let _effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"first")));

    // RR with our current low (== V(R) == 1).
    let frame = one_frame(&mut conn);
    assert_eq!(
        frame.control(),
        ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: Seq::new(1, Modulus::Mod8).unwrap(),
            poll_final: PollFinal::Final(Final::NotFinal),
        }
    );
}

fn rnr_response(ctx: &LinkContext, nr: u8) -> Frame {
    Frame::response_s(
        ctx.remote_id,
        ctx.local_id,
        SupervisoryKind::Rnr,
        Seq::new(nr, Modulus::Mod8).unwrap(),
        Final::NotFinal,
    )
}

#[test]
fn recv_window_full_sends_rnr() {
    let ctx = link_context();
    let mut conn = Connected::initial(Recovery::new(
        RejectMode::Rej,
        WindowSize::new(3, Modulus::Mod8).unwrap(),
    ));
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(1, 0, b"b")));
    let effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(2, 0, b"c")));
    assert_eq!(effects.timers, all_acknowledged(&ctx).then(t2_restart(&ctx)));
    assert!(conn.flow.contains(Busy::RX));
    assert_eq!(conn.take_frames(), vec![]);

    let effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(3, 0, b"d")));
    assert_eq!(effects.timers, all_acknowledged(&ctx));
    assert_eq!(conn.take_frames(), vec![]);

    conn.on_t2_expired(&ctx);
    assert_eq!(conn.take_frames(), vec![rnr_response(&ctx, 3)]);

    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(3, 0, b"d")));
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(4, 0, b"e")));
    conn.on_t2_expired(&ctx);
    assert_eq!(conn.take_frames(), vec![]);
    assert!(conn.flow.contains(Busy::RX));
}

#[test]
fn a_poll_while_busy_draws_exactly_one_rnr_final() {
    let ctx = link_context();
    let mut conn = default_connected();
    for ns in 0u8..4 {
        let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(ns, 0, b"x")));
    }
    conn.on_t2_expired(&ctx);
    let _ = conn.take_frames();

    let _ = conn.on_i_frame(&ctx, IFrame::of(&poll_i_frame(4, 0, b"y")));
    assert_eq!(
        conn.take_frames(),
        vec![local_to_remote::s_response(SupervisoryKind::Rnr, 4, Final::Final)]
    );
}

#[test]
fn a_polled_frame_that_fills_the_window_draws_exactly_one_rnr_final() {
    let ctx = link_context();
    let mut conn = default_connected();
    for ns in 0u8..3 {
        let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(ns, 0, b"x")));
    }
    let _ = conn.take_frames();

    let _ = conn.on_i_frame(&ctx, IFrame::of(&poll_i_frame(3, 0, b"y")));
    assert_eq!(
        conn.take_frames(),
        vec![local_to_remote::s_response(SupervisoryKind::Rnr, 4, Final::Final)]
    );
    conn.on_t2_expired(&ctx);
    assert_eq!(conn.take_frames(), vec![]);
}

#[test]
fn a_frame_the_window_holds_is_acknowledged_before_the_session_reads_it() {
    let ctx = link_context();
    let mut conn = default_connected();

    // The peer sends one, and polls with the next.  What we
    // acknowledge is what we have, not what the session has read:
    // a peer cannot tell a frame we are holding from one it lost.
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));
    let _ = conn.on_i_frame(&ctx, IFrame::of(&poll_i_frame(1, 0, b"b")));
    let frames = conn.take_frames();
    assert_eq!(
        frames.last().map(|f| f.control()),
        Some(ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: Seq::new(2, Modulus::Mod8).unwrap(),
            poll_final: PollFinal::Final(Final::Final),
        }),
        "both are ours, and N(R) says so"
    );
    assert!(!conn.flow.contains(Busy::RX), "two of four slots is not busy");

    // The session reads them at its own pace, and that changes
    // nothing on the wire: they were acknowledged when they came.
    assert!(conn.take_rx_data(&ctx).is_some());
    assert!(conn.take_rx_data(&ctx).is_some());
    assert!(conn.take_rx_data(&ctx).is_none());
}

#[test]
fn a_window_the_session_has_not_emptied_says_so_with_rnr() {
    let ctx = link_context();
    let mut conn = default_connected();

    // Four frames fill the window, and all four are acknowledged.
    // The last says the receiver cannot take more: that is what
    // RNR is for, and the peer waits rather than retransmitting.
    for ns in 0u8..4 {
        let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(ns, 0, b"x")));
    }
    conn.on_t2_expired(&ctx);
    let frames = conn.take_frames();
    assert_eq!(
        frames.last().map(|f| f.control()),
        Some(ControlField::S {
            kind: SupervisoryKind::Rnr,
            nr: Seq::new(4, Modulus::Mod8).unwrap(),
            poll_final: PollFinal::Final(Final::NotFinal),
        }),
        "four received, four acknowledged, and no room for a fifth"
    );
    assert!(conn.flow.contains(Busy::RX));

    // The session takes one: there is room again, and the peer is
    // told with an RR at the same N(R).
    let _ = conn.take_rx_data(&ctx).expect("a frame to take");
    assert_eq!(
        conn.take_frames(),
        vec![local_to_remote::s_response(SupervisoryKind::Rr, 4, Final::NotFinal)]
    );
    assert!(!conn.flow.contains(Busy::RX));
}

/// Window=4 (Mod8 default, = modulus/2): the is_full() guard must
/// fire before the distance heuristic.  Without it, ns=4 has
/// distance=4 >= modulus/2=4 and would be misclassified as "below low."
#[test]
fn recv_window_full_at_modulus_half_sends_rnr() {
    let ctx = link_context();
    let mut conn = default_connected(); // window=4, Mod8

    // Fill all 4 slots.
    for ns in 0u8..4 {
        let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(ns, 0, b"x")));
    }
    assert!(conn.windows.rx.is_full());

    // ns=4: distance=4=modulus/2.  Without is_full() guard, this
    // would hit "below low" and produce RR instead of RNR.
    let _effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(4, 0, b"y")));
    conn.on_t2_expired(&ctx);

    let frames = conn.take_frames();
    assert!(
        frames.iter().all(|f| is_supervisory(f, SupervisoryKind::Rnr)),
        "expected RNRs, got {:?}",
        frames.iter().map(|f| f.control()).collect::<std::vec::Vec<_>>()
    );
    assert!(conn.flow.contains(Busy::RX));
}

/// Above-window frame when window is NOT full: distance >= window_size
/// but < modulus/2.  Peer skipped sequence numbers — sequencing error,
/// not flow control.  Sends REJ per AX.25 §4.3.2.4.
#[test]
fn recv_window_above_window_not_full_sends_rej() {
    let ctx = link_context();
    let mut conn = Connected::initial(Recovery::new(
        RejectMode::Rej,
        WindowSize::new(3, Modulus::Mod8).unwrap(),
    ));

    // Insert frames 0 and 1 — window has 2 of 3 slots occupied.
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(1, 0, b"b")));
    assert!(!conn.windows.rx.is_full());

    // ns=3: distance=3=window_size.  Outside window but < modulus/2=4.
    // Peer jumped ahead — trigger REJ, not RxBusy.
    let effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(3, 0, b"c")));

    let frame = one_frame(&mut conn);
    assert!(
        is_supervisory(&frame, SupervisoryKind::Rej),
        "expected REJ for above-window frame, got {:?}",
        frame.control()
    );
    assert!(!conn.flow.contains(Busy::RX), "above-window should not enter RxBusy");
    assert_eq!(conn.conditions.rejected, Rejected::Rej);
    // Error P: N(S) out of window.
    assert_eq!(effects.indications, vec![Indication::Error { code: ErrorCode::P }],);

    // The same frame again while the REJ stands: error P again, and
    // no second REJ.
    let effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(3, 0, b"c")));
    assert_eq!(
        effects,
        WindowEffects {
            timers: all_acknowledged(&ctx),
            indications: vec![Indication::Error { code: ErrorCode::P }],
            ..WindowEffects::NONE
        }
    );
    assert_eq!(conn.take_frames(), vec![]);

    let effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(4, 0, b"d")));
    assert_eq!(effects.indications, vec![Indication::Error { code: ErrorCode::P }]);
    assert_eq!(conn.take_frames(), vec![]);
}

#[test]
fn a_frame_is_old_or_new_by_its_place_from_vr_however_far_the_session_lags() {
    let ctx = link_context();
    let hears = |conn: &mut Connected, ns: u8| {
        let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(ns % 8, 0, b"x")));
        conn.take_frames()
    };
    for reject_mode in [RejectMode::Rej, RejectMode::Srej, RejectMode::SrejMultiframe] {
        for (k, unread) in (1..=4u8).flat_map(|k| (0..k).map(move |unread| (k, unread))) {
            let window_size = WindowSize::new(k, Modulus::Mod8).unwrap();
            let mut conn = Connected::initial(Recovery::new(reject_mode, window_size));
            for ns in 0..4 {
                assert_eq!(hears(&mut conn, ns), vec![]);
                assert!(conn.take_rx_data(&ctx).is_some());
                let _ = conn.take_frames();
            }
            for ns in 4..4 + unread {
                assert_eq!(hears(&mut conn, ns), vec![]);
            }
            let vr = 4 + unread;
            let rr = local_to_remote::s_response(SupervisoryKind::Rr, vr % 8, Final::NotFinal);
            let case = format!("{reject_mode:?} k={k} unread={unread}");
            for behind in 1..=k {
                let copy = hears(&mut conn.clone(), vr - behind);
                assert_eq!(copy, vec![rr.clone()], "{case} behind={behind}");
            }
            for ahead in 1..k {
                let new = hears(&mut conn.clone(), vr + ahead);
                assert!(!new.contains(&rr), "{case} ahead={ahead}: {new:?}");
            }
        }
    }
}

#[test]
fn take_rx_data_delivers_and_syncs_vr() {
    let ctx = link_context();
    let mut conn = default_connected();

    // Insert frame 0.
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"hello")));

    // take_rx_data returns the frame and syncs vr.
    let (_pid, data) = conn.take_rx_data(&ctx).expect("data should be available");
    assert_eq!(&data[..], b"hello");
    assert_eq!(conn.windows.rx.vr().value(), 1, "acknowledged when it arrived");
    // Not busy, and nothing is owed by the taking: the peer was
    // told what we had when we had it.
    assert_eq!(conn.take_frames(), vec![]);
}

#[test]
fn take_rx_data_clears_rx_busy_and_sends_rr() {
    let ctx = link_context();
    let mut conn = Connected::initial(Recovery::new(
        RejectMode::Rej,
        WindowSize::new(3, Modulus::Mod8).unwrap(),
    ));

    // Fill 3-slot window.
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(1, 0, b"b")));
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(2, 0, b"c")));

    // Trigger RxBusy by receiving a 4th frame.
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(3, 0, b"d")));
    assert!(conn.flow.contains(Busy::RX));

    // Drain the RNRs the busy condition pushed.
    let _ = conn.take_frames();

    // Consume one frame — clears RxBusy, produces RR.
    let (_pid, data) = conn.take_rx_data(&ctx).expect("data available");
    assert_eq!(&data[..], b"a");
    assert!(!conn.flow.contains(Busy::RX));
    assert_eq!(conn.flow, Busy::empty());

    // The RR names the three we have, which is what it named
    // before: what changed is that there is room again.
    let frame = one_frame(&mut conn);
    assert_eq!(
        frame.control(),
        ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: Seq::new(3, Modulus::Mod8).unwrap(),
            poll_final: PollFinal::Final(Final::NotFinal),
        }
    );
}

#[test]
fn take_rx_data_returns_none_on_gap() {
    let ctx = link_context();
    let mut conn = default_connected();

    // Insert frame 1 (gap at 0).
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(1, 0, b"b")));

    // take_rx_data returns None — gap at head.
    assert!(conn.take_rx_data(&ctx).is_none());
}

#[test]
fn recv_window_srej_for_newly_revealed_gap() {
    // SREJ mode: out-of-order frame sends SREJ for the newly
    // revealed gap (contiguous range old_high.next()..ns).
    let ctx = link_context();
    let mut conn = Connected::initial(Recovery::new(
        RejectMode::Srej,
        WindowSize::new(4, Modulus::Mod8).unwrap(),
    ));

    // Frame 0 first (in order, no gap).
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));

    // Frame 2 arrives — gap at 1.
    let _effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(2, 0, b"c")));

    let frame = one_frame(&mut conn);
    assert_eq!(
        frame.control(),
        ControlField::S {
            kind: SupervisoryKind::Srej,
            nr: Seq::new(1, Modulus::Mod8).unwrap(),
            poll_final: PollFinal::Final(Final::Final),
        }
    );
}

#[test]
fn recv_window_srej_not_repeated_for_known_gap() {
    // Subsequent frames after a gap don't re-SREJ for the same gap.
    let ctx = link_context();
    let mut conn = Connected::initial(Recovery::new(
        RejectMode::Srej,
        WindowSize::new(4, Modulus::Mod8).unwrap(),
    ));

    // Frame 1 reveals gap at 0 → SREJ(0).
    let _effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(1, 0, b"b")));
    assert_eq!(conn.take_frames().len(), 1);

    // Frame 2 arrives — no NEW gap (0 already SREJ'd, 1 already received).
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(2, 0, b"c")));

    // No transmit — no new gaps to report.
    assert_eq!(conn.take_frames(), vec![]);
}

#[test]
fn recv_window_srej_gap_fill_no_spurious_reject() {
    // SREJ mode: filling a known gap should NOT send another
    // reject.  old_high doesn't move on gap-fill, so the
    // ns.distance_from(old_high) wraps to a large value unless
    // we guard against it.
    let ctx = link_context();
    let mut conn = Connected::initial(Recovery::new(
        RejectMode::Srej,
        WindowSize::new(4, Modulus::Mod8).unwrap(),
    ));

    // Frame 2 arrives — SREJ(0), SREJ(1) for the gap: two is half
    // the window, which is not yet a gap for REJ.
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(2, 0, b"c")));
    assert_eq!(
        conn.take_frames(),
        vec![
            Frame::response_s(
                ctx.remote_id,
                ctx.local_id,
                SupervisoryKind::Srej,
                Seq::new(0, Modulus::Mod8).unwrap(),
                Final::Final,
            ),
            Frame::response_s(
                ctx.remote_id,
                ctx.local_id,
                SupervisoryKind::Srej,
                Seq::new(1, Modulus::Mod8).unwrap(),
                Final::NotFinal,
            ),
        ]
    );

    // Frame 1 fills part of the gap — should be silent.
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(1, 0, b"b")));
    assert_eq!(conn.take_frames(), vec![]);

    // Frame 0 fills the rest — should also be silent.
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));
    assert_eq!(conn.take_frames(), vec![]);
}

#[test]
fn recv_window_srej_large_gap_falls_back_to_rej() {
    // Gap larger than half the window → fall back to REJ.
    let ctx = link_context();
    let mut conn = Connected::initial(Recovery::new(
        RejectMode::Srej,
        WindowSize::new(4, Modulus::Mod8).unwrap(),
    ));

    // Frame 3 arrives with low=0 → gap of 3 (> half of 4) → REJ.
    let _effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(3, 0, b"d")));

    let frame = one_frame(&mut conn);
    assert_eq!(
        frame.control(),
        ControlField::S {
            kind: SupervisoryKind::Rej,
            nr: Seq::zero(Modulus::Mod8),
            poll_final: PollFinal::Final(Final::NotFinal),
        }
    );
}

fn selecting(reject_mode: RejectMode) -> Connected {
    Connected::initial(Recovery::new(reject_mode, WindowSize::new(4, Modulus::Mod8).unwrap()))
}

#[test]
fn a_poll_heard_before_the_srej_has_gone_draws_one_srej_final_and_no_rr() {
    let ctx = link_context();
    for reject_mode in [RejectMode::Srej, RejectMode::SrejMultiframe] {
        let mut conn = selecting(reject_mode);
        let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));
        let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(2, 0, b"c")));
        let _ = conn.on_i_frame(&ctx, IFrame::of(&poll_i_frame(3, 0, b"d")));
        assert_eq!(
            conn.take_frames(),
            [local_to_remote::s_response(SupervisoryKind::Srej, 1, Final::Final)],
            "{reject_mode:?}"
        );
        assert!(!conn.conditions.ack_pending);
    }
}

#[test]
fn the_answer_to_a_poll_leaves_a_waiting_srej_for_another_frame_where_the_form_is_plain() {
    let ctx = link_context();
    let mut conn = selecting(RejectMode::Srej);
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(2, 0, b"c")));
    let _ = conn.on_i_frame(&ctx, IFrame::of(&poll_i_frame(3, 0, b"d")));
    assert_eq!(
        conn.take_frames(),
        [
            local_to_remote::s_response(SupervisoryKind::Srej, 1, Final::NotFinal),
            local_to_remote::s_response(SupervisoryKind::Srej, 0, Final::Final),
        ]
    );
}

#[test]
fn the_answer_to_a_poll_takes_the_place_of_every_waiting_srej_in_the_multiframe_form() {
    let ctx = link_context();
    let mut conn = selecting(RejectMode::SrejMultiframe);
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(1, 0, b"b")));
    let _ = conn.on_i_frame(&ctx, IFrame::of(&poll_i_frame(3, 0, b"d")));
    let srej = local_to_remote::s_response(SupervisoryKind::Srej, 0, Final::Final);
    assert_eq!(conn.take_frames(), [srej.with_info(Bytes::from_static(&[0x40]))]);
}

#[test]
fn recv_window_srej_window4_gap_fill() {
    // SREJ with default window=4 (not 7).
    let ctx = link_context();
    let mut conn = default_connected();
    // default_connected is Mod8/Rej — override to SREJ.
    conn.reject_mode = RejectMode::Srej;

    // Frame 0 in order.
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"a")));

    // Frame 2: gap at 1 → SREJ(1).
    let _effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(2, 0, b"c")));
    let frame = one_frame(&mut conn);
    assert_eq!(
        frame.control(),
        ControlField::S {
            kind: SupervisoryKind::Srej,
            nr: Seq::new(1, Modulus::Mod8).unwrap(),
            poll_final: PollFinal::Final(Final::Final),
        }
    );

    // Fill the gap with frame 1 — silent.
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(1, 0, b"b")));
    assert_eq!(conn.take_frames(), vec![]);
}

#[test]
fn recv_window_srej_window4_large_gap_falls_back() {
    // Window=4, half=2.  Gap of 3 should fall back to REJ.
    let ctx = link_context();
    let mut conn = default_connected();
    conn.reject_mode = RejectMode::Srej;

    // Frame 3 arrives with low=0 → gap of 3 (> half of 4) → REJ.
    let _effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(3, 0, b"d")));
    let frame = one_frame(&mut conn);
    assert_eq!(
        frame.control(),
        ControlField::S {
            kind: SupervisoryKind::Rej,
            nr: Seq::zero(Modulus::Mod8),
            poll_final: PollFinal::Final(Final::NotFinal),
        }
    );
}

// --- Connected supervisory frame handling ---

fn inbound_s_frame(kind: SupervisoryKind, nr: u8, poll: bool) -> Frame {
    Frame::command_s(
        id("NJ7P"),
        id("N7LEM"),
        kind,
        Seq::new(nr, Modulus::Mod8).unwrap(),
        if poll { Poll::Poll } else { Poll::NoPoll },
    )
}

#[test]
fn connected_rr_advances_va() {
    let ctx = link_context();
    let mut conn = default_connected();

    // Send 3 frames: V(S)=3, V(A)=0.
    for i in 0..3 {
        let _ = conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from(vec![i]));
    }
    assert_eq!(conn.vs().value(), 3);

    // RR N(R)=2 → V(A) advances to 2.
    let effects =
        conn.on_s_frame(&ctx, SFrame::of(&inbound_s_frame(SupervisoryKind::Rr, 2, false)));
    assert_eq!(conn.va().value(), 2);

    // Frame 2 is still outstanding: T1 starts over on it (SDL C4.7).
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.timing.t1()));
}

#[test]
fn connected_rr_all_acked_stops_t1() {
    let ctx = link_context();
    let mut conn = default_connected();

    // Send 2 frames.
    let _ = conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"a"));
    let _ = conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"b"));

    // RR N(R)=2 → all acked, T1 stopped and T3 started.
    let effects =
        conn.on_s_frame(&ctx, SFrame::of(&inbound_s_frame(SupervisoryKind::Rr, 2, false)));
    assert_eq!(conn.va().value(), 2);
    assert_eq!(effects.timers, all_acknowledged(&ctx));
}

#[test]
fn connected_rnr_sets_tx_busy() {
    let ctx = link_context();
    let mut conn = default_connected();

    let _ = conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"a"));
    let _ = conn.on_s_frame(&ctx, SFrame::of(&inbound_s_frame(SupervisoryKind::Rnr, 1, false)));

    assert!(conn.flow.contains(Busy::TX));
    // Can't send while peer is busy.
    assert!(
        conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"b"))
            .is_err()
    );
}

// --- T1 and T3 follow acknowledgments (SDL C4.7, check I frames acknowledged) ---

/// A link with `count` frames out, taken off the air.
fn sent(ctx: &LinkContext, count: u8) -> Connected {
    let mut conn = default_connected();
    for i in 0..count {
        let _ = conn
            .on_data_request(ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from(vec![i]))
            .expect("room");
    }
    conn.take_frames();
    conn
}

/// Everything acknowledged: T1 stops and T3 watches the idle link.
fn all_acknowledged(ctx: &LinkContext) -> Timers {
    Timers::stop(TimerId::T1).and_start(TimerId::T3, ctx.params.idle_timeout)
}

#[test]
fn an_i_frame_that_acknowledges_everything_stops_t1_and_starts_t3() {
    let ctx = link_context();
    let mut conn = sent(&ctx, 1);
    let effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 1, b"x")));
    assert_eq!(
        effects.timers,
        all_acknowledged(&ctx).and_start(TimerId::T2, ctx.params.resp_delay)
    );
}

#[test]
fn an_i_frame_that_acknowledges_some_starts_t1_over() {
    let ctx = link_context();
    let mut conn = sent(&ctx, 2);
    let effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 1, b"x")));
    assert_eq!(
        effects.timers,
        Timers::start(TimerId::T1, ctx.timing.t1()).and_start(TimerId::T2, ctx.params.resp_delay)
    );
}

#[test]
fn an_rr_that_acknowledges_some_starts_t1_over() {
    let ctx = link_context();
    let mut conn = sent(&ctx, 2);
    let effects =
        conn.on_s_frame(&ctx, SFrame::of(&inbound_s_frame(SupervisoryKind::Rr, 1, false)));
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.timing.t1()));
}

#[test]
fn an_rr_that_acknowledges_everything_stops_t1_and_starts_t3() {
    let ctx = link_context();
    let mut conn = sent(&ctx, 2);
    let effects =
        conn.on_s_frame(&ctx, SFrame::of(&inbound_s_frame(SupervisoryKind::Rr, 2, false)));
    assert_eq!(effects.timers, all_acknowledged(&ctx));
}

#[test]
fn a_rej_sends_again_with_t1_started_over_and_t3_stopped() {
    let ctx = link_context();
    let mut conn = sent(&ctx, 2);
    let effects =
        conn.on_s_frame(&ctx, SFrame::of(&inbound_s_frame(SupervisoryKind::Rej, 1, false)));
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.timing.t1()).and_stop(TimerId::T3));
    let again: Vec<u8> = conn
        .take_frames()
        .iter()
        .filter_map(|f| match f.control() {
            ControlField::I { ns, .. } => Some(ns.value()),
            _ => None,
        })
        .collect();
    assert_eq!(again, vec![1]);
}

#[test]
fn the_first_frame_out_starts_t1_and_stops_t3() {
    let ctx = link_context();
    let mut conn = default_connected();
    let effects = conn
        .on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"x"))
        .expect("room");
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.timing.t1()).and_stop(TimerId::T3));
}

#[test]
fn a_link_that_comes_up_on_the_ua_starts_t3() {
    let mut ctx = link_context();
    let (_, effects) = up(SabmSent::new().on_ua(&mut ctx, &ua_frame()));
    assert_eq!(effects.timers, all_acknowledged(&ctx));
}

/// In recovery only the final response stops T1, and T3 does not run
/// beside it (SDL C4.5; Linux's state 4 takes N(R) and nothing else).
#[test]
fn in_timer_recovery_an_i_frame_leaves_t1_and_t3_alone() {
    let ctx = link_context();
    let mut tr = TimerRecovery { inner: sent(&ctx, 1), requeued: false };
    let effects = tr.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 1, b"x")));
    assert_eq!(effects.timers, Timers::start(TimerId::T2, ctx.params.resp_delay));
}

#[test]
fn connected_s_frame_invalid_nr_is_error_j() {
    let ctx = link_context();
    let mut conn = default_connected();

    let effects =
        conn.on_s_frame(&ctx, SFrame::of(&inbound_s_frame(SupervisoryKind::Rr, 5, false)));

    assert_eq!(effects.indications, vec![Indication::Error { code: ErrorCode::J }]);
    assert_eq!(conn.va().value(), 0);
}

fn connected_mod128() -> (Connected, LinkContext) {
    let ctx = LinkContext::new(
        id("NJ7P"),
        id("N7LEM"),
        NegotiatedParams::defaults_at(Modulus::Mod128),
        std::num::NonZeroU32::new(1200).unwrap(),
    );
    let conn =
        Connected::initial(Recovery::new(RejectMode::Rej, ctx.params.recovery.window_size()));
    (conn, ctx)
}

fn inbound_i_frame_mod128(ns: u8, nr: u8) -> Frame {
    Frame::command_i(
        id("NJ7P"),
        id("N7LEM"),
        Seq::new(ns, Modulus::Mod128).unwrap(),
        Seq::new(nr, Modulus::Mod128).unwrap(),
        Poll::NoPoll,
        urf_protocol::ax25::Pid::NoLayer3,
        Bytes::from_static(b"x"),
    )
}

/// What a mod-8 peer's I-frame looks like on a mod-128 link: its PID lands
/// where the second control octet is read, so the N(R) comes out around 120
/// and nothing else explains it.  Tolerance lets it by, which is
/// what LinBPQ and Direwolf do; what keeps it from arising is that no such link
/// is made, the negotiation having settled the modulus before either end
/// asked for a connection (ax25_collision_negotiated.cfg).
#[test]
fn an_impossible_nr_is_reported() {
    let (mut strict, ctx) = connected_mod128();
    let effects = strict.on_i_frame(&ctx, IFrame::of(&inbound_i_frame_mod128(0, 120)));
    assert_eq!(
        effects.indications,
        vec![Indication::Error { code: ErrorCode::J }],
        "the disagreement is reported, not swallowed"
    );
}

#[test]
fn connected_rej_retransmits() {
    let ctx = link_context();
    let mut conn = default_connected();

    // Send 3 frames: N(S) = 0, 1, 2.
    let _ =
        conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"zero"));
    let _ =
        conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"one"));
    let _ =
        conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"two"));
    assert_eq!(conn.vs().value(), 3);

    // Drain the initial I-frames so only retransmits remain.
    let _ = conn.take_frames();

    // REJ N(R)=1 → acks frame 0, retransmit from 1.
    let _effects =
        conn.on_s_frame(&ctx, SFrame::of(&inbound_s_frame(SupervisoryKind::Rej, 1, false)));
    assert_eq!(conn.va().value(), 1);

    // Should retransmit frames 1 and 2 (now in the tx_window).
    let frames = conn.take_frames();
    assert_eq!(frames.len(), 2);

    // V(S) stays at 3 (retransmits don't change V(S) — they reuse the
    // original N(S) values).
    assert_eq!(conn.vs().value(), 3);
}

#[test]
fn a_peer_that_rejects_every_burst_is_answered_at_once_only_n2_times() {
    // A REJ has the rest sent again at once, which is its point.
    // A peer that answers every burst with another REJ would
    // otherwise have the link retransmit as fast as the channel
    // takes it and never reach N2, which every other recovery
    // path counts toward (the class of linux-netdev/mod-orphan
    // PR 8).
    let ctx = link_context();
    let mut conn = default_connected();
    for text in [&b"zero"[..], b"one", b"two"] {
        let _ = conn.on_data_request(
            &ctx,
            urf_protocol::ax25::Pid::NoLayer3,
            Bytes::copy_from_slice(text),
        );
    }
    let _ = conn.take_frames();
    for _ in 0..ctx.params.max_retries {
        let _ = conn.on_s_frame(&ctx, SFrame::of(&inbound_s_frame(SupervisoryKind::Rej, 0, false)));
        assert_eq!(conn.take_frames().len(), 3, "sent again at once");
    }
    let _ = conn.on_s_frame(&ctx, SFrame::of(&inbound_s_frame(SupervisoryKind::Rej, 0, false)));
    assert_eq!(
        conn.take_frames().len(),
        0,
        "past N2 the burst waits for T1, whose recovery gives up"
    );
    // A frame that got through resets the count: the rest go at
    // once again.
    let _ = conn.on_s_frame(&ctx, SFrame::of(&inbound_s_frame(SupervisoryKind::Rej, 1, false)));
    assert_eq!(conn.take_frames().len(), 2);
}

#[test]
fn connected_srej_retransmits_one() {
    let ctx = link_context();
    let mut conn = Connected::initial(Recovery::new(
        RejectMode::Srej,
        WindowSize::new(4, Modulus::Mod8).unwrap(),
    ));

    // Send 3 frames.
    let _ =
        conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"zero"));
    let _ =
        conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"one"));
    let _ =
        conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"two"));

    // Drain the initial I-frames so only retransmits remain.
    let _ = conn.take_frames();

    // SREJ N(R)=1 → retransmit only frame 1.
    let _effects =
        conn.on_s_frame(&ctx, SFrame::of(&inbound_s_frame(SupervisoryKind::Srej, 1, false)));

    // Verify it's the right frame.
    let frame = one_frame(&mut conn);
    assert_eq!(&frame.info()[..], b"one");
}

// --- Connected disconnect and link reset ---

#[test]
fn connected_disconnect_request() {
    let ctx = link_context();
    let conn = default_connected();
    let (state, effects) = conn.on_disconnect_request(&ctx);

    assert_eq!(state, AwaitingRelease::new());

    // DISC command.
    let [ref disc] = effects.transmit[..] else {
        panic!("expected Send");
    };
    assert_eq!(disc.command_response(), CommandResponse::Command);
    assert_eq!(
        disc.control(),
        ControlField::U { kind: UnnumberedKind::Disc, poll_final: PollFinal::Poll(Poll::Poll) }
    );

    // T3 stopped, T1 started.
    assert_eq!(effects.timers, Timers::stop(TimerId::T3).and_start(TimerId::T1, ctx.timing.t1()));
}

#[test]
fn what_the_session_had_not_taken_is_handed_out_when_it_disconnects() {
    let ctx = link_context();
    let mut conn = default_connected();
    for (ns, text) in [(0, b"one"), (1, b"two")] {
        let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(ns, 0, text)));
    }
    let (_, effects) = conn.on_disconnect_request(&ctx);
    let data = |text| Indication::Data { pid: Pid::NoLayer3, data: Bytes::from_static(text) };
    assert_eq!(effects.indications, vec![data(b"one"), data(b"two")]);
}

#[test]
fn connected_on_disc() {
    let ctx = link_context();
    let conn = default_connected();
    let (state, effects) =
        conn.on_disc(&ctx, &remote_to_local::u_command(Unnumbered::Disc, Poll::Poll));

    assert_eq!(state, Disconnected);

    // UA response with F=1.
    let [ref ua] = effects.transmit[..] else {
        panic!("expected Send");
    };
    assert_eq!(ua.command_response(), CommandResponse::Response);
    assert_eq!(
        ua.control(),
        ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Final(Final::Final) }
    );

    // T1 and T3 stopped.
    assert_eq!(effects.timers, Timers::stop(TimerId::T1).and_stop(TimerId::T3));

    // Disconnect indication.
    assert_eq!(effects.indications, vec![Indication::Disconnect { remote: ctx.remote_id }]);
}

#[test]
fn recovery_with_frames_still_unacknowledged_sends_them_again_from_va() {
    let ctx = link_context();
    let mut conn = default_connected();
    for text in [&b"one"[..], b"two", b"three"] {
        let _ = conn
            .on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::copy_from_slice(text))
            .expect("room");
    }
    assert_eq!(conn.vs().value(), 3);
    conn.windows.tx.take_frames();
    let tr = TimerRecovery { inner: conn, requeued: false };

    // The peer's RR(F) acknowledges one: two and three go again,
    // and T1 runs on them.
    let (mut back, effects) =
        tr.on_final_response(&ctx, SFrame::answering(SupervisoryKind::Rr, mod8(1))).recovering();
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.timing.t1()).and_stop(TimerId::T3));
    let again: Vec<u8> = back
        .inner
        .take_frames()
        .iter()
        .filter_map(|f| match f.control() {
            ControlField::I { ns, .. } => Some(ns.value()),
            _ => None,
        })
        .collect();
    assert_eq!(again, vec![1, 2]);

    // Everything acknowledged: nothing goes, T1 stops, T3 watches.
    let mut conn = default_connected();
    let _ = conn
        .on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"x"))
        .expect("room");
    conn.windows.tx.take_frames();
    let tr = TimerRecovery { inner: conn, requeued: false };
    let (mut back, effects) =
        tr.on_final_response(&ctx, SFrame::answering(SupervisoryKind::Rr, mod8(1))).recovered();
    assert_eq!(
        effects.timers,
        Timers::stop(TimerId::T1).and_start(TimerId::T3, ctx.params.idle_timeout)
    );
    assert!(back.take_frames().is_empty());
}

fn mod8(n: u8) -> Seq {
    Seq::new(n, Modulus::Mod8).unwrap()
}

impl Answered {
    /// The link still recovering, and what the answer did.
    fn recovering(self) -> (TimerRecovery, WindowEffects) {
        match self {
            Self::Recovering(tr, effects) => (tr, effects),
            Self::Recovered(..) => panic!("recovery ended"),
        }
    }

    /// The link recovered, and what the answer did.
    fn recovered(self) -> (Connected, WindowEffects) {
        match self {
            Self::Recovered(connected, effects) => (connected, effects),
            Self::Recovering(..) => panic!("still recovering"),
        }
    }
}

/// A link in timer recovery with "one", "two" and "three" sent and
/// none acknowledged, `retries` enquiries into it.
fn recovering_with_three_out(ctx: &LinkContext, retries: u8) -> TimerRecovery {
    let mut conn = default_connected();
    for text in [&b"one"[..], b"two", b"three"] {
        let _ = conn
            .on_data_request(ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::copy_from_slice(text))
            .expect("room");
    }
    conn.windows.tx.take_frames();
    conn.conditions.retry_count = retries;
    TimerRecovery { inner: conn, requeued: false }
}

#[test]
fn frames_that_do_not_end_recovery_leave_the_retry_count() {
    let ctx = link_context();
    let mut tr = recovering_with_three_out(&ctx, 2);

    let _ = tr.on_s_frame(
        &ctx,
        SFrame::of(&local_to_remote::s_response(SupervisoryKind::Rr, 1, Final::NotFinal)),
    );
    let _ = tr.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 2, b"a")));
    assert_eq!(tr.inner.va().value(), 2);
    assert_eq!(tr.inner.conditions.retry_count, 2);
}

#[test]
fn timer_recovery_t1_sends_enquiry() {
    let ctx = link_context();
    let conn = default_connected();
    let tr = TimerRecovery { inner: conn, requeued: false };
    let result = tr.on_t1_expired(&ctx);

    let Retry::Again(mut next, effects) = result else {
        panic!("expected Retry");
    };
    assert_eq!(next.inner.conditions.retry_count, 1);

    // RR P=1 enquiry (command).
    let frames = next.inner.windows.tx.take_frames();
    let [ref rr] = frames[..] else {
        panic!("expected Send");
    };
    assert_eq!(rr.command_response(), CommandResponse::Command);
    assert_eq!(
        rr.control(),
        ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: Seq::zero(Modulus::Mod8),
            poll_final: PollFinal::Poll(Poll::Poll),
        }
    );

    // T1 restarted.
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.timing.t1()));
}

#[test]
fn timer_recovery_t1_gives_up() {
    let ctx = link_context();
    let mut conn = default_connected();
    conn.conditions.retry_count = ctx.params.max_retries;
    let tr = TimerRecovery { inner: conn, requeued: false };
    let result = tr.on_t1_expired(&ctx);

    let Retry::GiveUp(next, effects) = result else {
        panic!("expected GiveUp");
    };
    assert_eq!(next, Disconnected);
    assert_eq!(effects.indications, vec![Indication::Error { code: ErrorCode::T }]);
}

#[test]
fn timer_recovery_t1_expired_peer_busy_gives_error_u() {
    let ctx = link_context();
    let mut conn = default_connected();
    conn.conditions.retry_count = ctx.params.max_retries;
    // Set TxBusy to simulate extended peer busy.
    conn.flow = super::Busy::TX;
    let tr = TimerRecovery { inner: conn, requeued: false };
    let result = tr.on_t1_expired(&ctx);

    let Retry::GiveUp(next, effects) = result else {
        panic!("expected GiveUp");
    };
    assert_eq!(next, Disconnected);
    assert_eq!(effects.indications, vec![Indication::Error { code: ErrorCode::U }]);
}

#[test]
fn giving_up_with_frames_unacknowledged_is_error_i_busy_peer_or_not() {
    let ctx = link_context();
    for flow in [Busy::empty(), Busy::TX] {
        let mut tr = recovering_with_three_out(&ctx, ctx.params.max_retries);
        tr.inner.flow = flow;
        let Retry::GiveUp(_, effects) = tr.on_t1_expired(&ctx) else {
            panic!("N2 reached");
        };
        assert_eq!(effects.indications, vec![Indication::Error { code: ErrorCode::I }], "{flow:?}");
    }
}

#[test]
fn giving_up_at_n2_sends_dm_with_f_clear() {
    let ctx = link_context();
    let tr = recovering_with_three_out(&ctx, ctx.params.max_retries);
    let Retry::GiveUp(next, effects) = tr.on_t1_expired(&ctx) else {
        panic!("N2 reached");
    };
    assert_eq!(next, Disconnected);
    assert_eq!(
        effects,
        Effects {
            transmit: vec![Frame::response_u(
                ctx.remote_id,
                ctx.local_id,
                Unnumbered::Dm,
                Final::NotFinal,
            )],
            indications: vec![Indication::Error { code: ErrorCode::I }],
            ..Effects::EMPTY
        }
    );
}

#[test]
fn timer_recovery_final_response_recovers() {
    let ctx = link_context();
    let mut conn = default_connected();

    // Send a frame so V(S)=1, V(A)=0.
    let _ =
        conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"test"));

    conn.conditions.retry_count = 2;
    let tr = TimerRecovery { inner: conn, requeued: false };

    // RR F=1 with N(R)=1 — acks our frame, recovery complete, and
    // the retry count starts over.
    let (connected, effects) =
        tr.on_final_response(&ctx, SFrame::answering(SupervisoryKind::Rr, mod8(1))).recovered();
    assert_eq!(connected.va().value(), 1);
    assert_eq!(connected.conditions.retry_count, 0);
    // T1 stopped since all acked, T3 started.
    assert_eq!(
        effects.timers,
        Timers::stop(TimerId::T1).and_start(TimerId::T3, ctx.params.idle_timeout)
    );
}

#[test]
fn timer_recovery_delegates_i_frame() {
    let ctx = link_context();
    let conn = default_connected();
    let mut tr = TimerRecovery { inner: conn, requeued: false };

    let _effects = tr.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, b"during_recovery")));

    // Data in the receive window, where recovery leaves it too.
    let (_pid, data) = tr.inner.windows.rx.take_next().expect("frame should be in window");
    assert_eq!(data, Bytes::from_static(b"during_recovery"));
    assert!(
        tr.inner.conditions.ack_pending,
        "the peer is owed word of a frame we have, read or not"
    );
}

#[test]
fn timer_recovery_partial_ack_does_not_stop_t1() {
    // Partial ack: 2 frames outstanding, peer acks only the first.
    // T1 must NOT be stopped since V(A)≠V(S).
    let ctx = link_context();
    let mut conn = default_connected();

    let _ = conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"a"));
    let _ = conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"b"));
    // V(S)=2, V(A)=0.

    let tr = TimerRecovery { inner: conn, requeued: false };

    // RR F=1 N(R)=1 — acks frame 0, frame 1 still outstanding.
    let (recovering, effects) =
        tr.on_final_response(&ctx, SFrame::answering(SupervisoryKind::Rr, mod8(1))).recovering();
    assert_eq!(recovering.inner.va().value(), 1);
    assert_eq!(recovering.inner.vs().value(), 2);
    // V(A)=1 ≠ V(S)=2: frame 1 goes again and T1 runs on it.
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.timing.t1()).and_stop(TimerId::T3));
}

#[test]
fn timer_recovery_rnr_final_sets_tx_busy() {
    // RNR F=1 as the final response: peer is busy, recover to
    // Connected with tx_busy set.
    let ctx = link_context();
    let mut conn = default_connected();
    let _ =
        conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"data"));
    // V(S)=1, V(A)=0.

    let tr = TimerRecovery { inner: conn, requeued: false };

    // RNR F=1 N(R)=1 — acks the frame, but peer says "stop sending."
    let (connected, effects) =
        tr.on_final_response(&ctx, SFrame::answering(SupervisoryKind::Rnr, mod8(1))).recovered();
    assert_eq!(connected.va().value(), 1);
    assert!(connected.flow.contains(Busy::TX), "tx_busy must be set after RNR");
    assert_eq!(connected.conditions.retry_count, 0);
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.timing.t1()).and_stop(TimerId::T3));
}

#[test]
fn t1_polls_a_peer_whose_final_rnr_acknowledged_everything() {
    let ctx = link_context();
    let mut conn = default_connected();
    let _ = conn
        .on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"x"))
        .expect("room");
    conn.windows.tx.take_frames();
    let (connected, _) = TimerRecovery { inner: conn, requeued: false }
        .on_final_response(&ctx, SFrame::answering(SupervisoryKind::Rnr, mod8(1)))
        .recovered();

    let (mut recovering, effects) = connected.on_t1_expired(&ctx);
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.timing.t1()));
    assert_eq!(
        recovering.inner.take_frames(),
        vec![Frame::command_s(
            ctx.remote_id,
            ctx.local_id,
            SupervisoryKind::Rr,
            mod8(0),
            Poll::Poll,
        )]
    );
}

fn peers_s(ctx: &LinkContext, kind: SupervisoryKind, nr: u8) -> Frame {
    Frame::response_s(ctx.local_id, ctx.remote_id, kind, mod8(nr), Final::NotFinal)
}

fn sent_again(frames: &[Frame]) -> Vec<(u8, &[u8])> {
    frames
        .iter()
        .filter_map(|f| match f.control() {
            ControlField::I { ns, .. } => Some((ns.value(), &f.info()[..])),
            _ => None,
        })
        .collect()
}

fn busy_after_final_rnr(ctx: &LinkContext) -> TimerRecovery {
    let (tr, _) = recovering_with_three_out(ctx, 1)
        .on_final_response(ctx, SFrame::answering(SupervisoryKind::Rnr, mod8(1)))
        .recovering();
    tr
}

#[test]
fn an_rr_that_clears_a_final_rnr_in_recovery_sends_the_rest_again_from_va() {
    let ctx = link_context();
    let mut tr = busy_after_final_rnr(&ctx);
    assert_eq!(tr.inner.take_frames(), vec![]);

    let effects = tr.on_s_frame(&ctx, SFrame::of(&peers_s(&ctx, SupervisoryKind::Rr, 1)));
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.timing.t1()));
    assert_eq!(sent_again(&tr.inner.take_frames()), vec![(1, &b"two"[..]), (2, &b"three"[..])]);

    let _ = tr.on_s_frame(&ctx, SFrame::of(&peers_s(&ctx, SupervisoryKind::Rr, 1)));
    assert_eq!(tr.inner.take_frames(), vec![]);
}

#[test]
fn a_poll_that_clears_a_final_rnr_in_recovery_is_answered_before_the_rest_goes_again() {
    let ctx = link_context();
    let mut tr = busy_after_final_rnr(&ctx);
    let _ = tr.on_s_frame(
        &ctx,
        SFrame::of(&remote_to_local::s_command(SupervisoryKind::Rr, 1, Poll::Poll)),
    );
    let frames = tr.inner.take_frames();
    assert_eq!(frames[0], local_to_remote::s_response(SupervisoryKind::Rr, 0, Final::Final));
    assert_eq!(sent_again(&frames[1..]), vec![(1, &b"two"[..]), (2, &b"three"[..])]);
    assert_eq!(frames.len(), 3);
}

#[test]
fn an_rr_that_clears_a_final_rnr_and_acknowledges_everything_sends_nothing_again() {
    let ctx = link_context();
    let mut tr = busy_after_final_rnr(&ctx);
    let effects = tr.on_s_frame(&ctx, SFrame::of(&peers_s(&ctx, SupervisoryKind::Rr, 3)));
    assert_eq!(effects.timers, Timers::NONE);
    assert_eq!(tr.inner.take_frames(), vec![]);
    assert_eq!((tr.inner.va().value(), tr.inner.vs().value()), (3, 3));
}

#[test]
fn a_rej_that_clears_a_final_rnr_in_recovery_sends_the_rest_once() {
    let ctx = link_context();
    let mut tr = busy_after_final_rnr(&ctx);
    let _ = tr.on_s_frame(&ctx, SFrame::of(&peers_s(&ctx, SupervisoryKind::Rej, 1)));
    assert_eq!(sent_again(&tr.inner.take_frames()), vec![(1, &b"two"[..]), (2, &b"three"[..])]);
}

#[test]
fn an_rr_that_clears_an_rnr_without_f_in_recovery_sends_nothing_again() {
    let ctx = link_context();
    let mut tr = recovering_with_three_out(&ctx, 1);
    let _ = tr.on_s_frame(&ctx, SFrame::of(&peers_s(&ctx, SupervisoryKind::Rnr, 1)));
    let _ = tr.on_s_frame(&ctx, SFrame::of(&peers_s(&ctx, SupervisoryKind::Rr, 1)));
    assert_eq!(tr.inner.take_frames(), vec![]);
}

#[test]
fn an_rr_that_clears_a_busy_peer_in_connected_sends_nothing_again() {
    let ctx = link_context();
    let TimerRecovery { mut inner, .. } = recovering_with_three_out(&ctx, 0);
    let _ = inner.on_s_frame(&ctx, SFrame::of(&peers_s(&ctx, SupervisoryKind::Rnr, 1)));
    let _ = inner.on_s_frame(&ctx, SFrame::of(&peers_s(&ctx, SupervisoryKind::Rr, 1)));
    assert_eq!(inner.take_frames(), vec![]);
}

/// A final RNR that leaves frames unacknowledged sends nothing to the
/// peer that has just said it is busy: SDL C4.5's "invoke
/// retransmission" only queues them, and "I frame pops off queue"
/// holds them while the peer is busy, as Linux requeues them and
/// ax25_kick sends nothing to a busy peer.  T1 runs on them.
#[test]
fn a_final_rnr_with_frames_unacknowledged_sends_nothing_to_the_busy_peer() {
    let ctx = link_context();
    let mut conn = default_connected();
    for text in [&b"one"[..], b"two"] {
        let _ = conn
            .on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::copy_from_slice(text))
            .expect("room");
    }
    conn.windows.tx.take_frames();
    let tr = TimerRecovery { inner: conn, requeued: false };

    let (mut back, effects) =
        tr.on_final_response(&ctx, SFrame::answering(SupervisoryKind::Rnr, mod8(1))).recovering();
    assert!(back.inner.flow.contains(Busy::TX));
    assert_eq!(back.inner.take_frames(), vec![]);
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.timing.t1()).and_stop(TimerId::T3));
}

// --- XID integration ---

#[test]
fn connected_sabm_while_connected_resets() {
    let mut ctx = link_context();
    let mut conn = default_connected();

    // Advance sequence state.
    let _ =
        conn.on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"data"));
    assert_eq!(conn.vs().value(), 1);

    // SABM received while connected → link reset.
    let (mut reset, effects) = conn.on_sabm_after(
        None,
        &mut ctx,
        &remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll),
    );

    // All sequence numbers reset to zero.
    assert_eq!(reset.vs().value(), 0);
    assert_eq!(reset.windows.rx.vr().value(), 0);
    assert_eq!(reset.va().value(), 0);

    // UA sent (in the new connection's tx_window).
    let frames = reset.windows.tx.take_frames();
    assert_eq!(frames.len(), 1);
    let ua = &frames[0];
    assert_eq!(
        ua.control(),
        ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Final(Final::Final) }
    );

    // Error F indication; nothing is outstanding, so T1 stops.
    assert_eq!(effects.indications, vec![Indication::Error { code: ErrorCode::F }]);
    assert_eq!(
        effects.timers,
        Timers::stop(TimerId::T1).and_start(TimerId::T3, ctx.params.idle_timeout)
    );
}

/// A SABM on a link an XID left at modulo 128 with a window of 32
/// starts the link over at modulo 8 with what the port gave it, as the
/// SDL's "set version 2.0" has it: the window is the port's 4, not a
/// 32 no modulo-8 window can hold.
#[test]
fn a_sabm_on_a_mod_128_link_starts_it_over_at_mod_8_with_the_ports_parameters() {
    let mut ctx = link_context();
    ctx.params = ctx.params.settled(NegotiatedParams::defaults_at(Modulus::Mod128));
    let conn =
        Connected::initial(Recovery::new(RejectMode::Rej, ctx.params.recovery.window_size()));

    let (reset, effects) = conn.on_sabm_after(
        None,
        &mut ctx,
        &remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll),
    );

    assert_eq!(ctx.params, NegotiatedParams::v2_0_defaults());
    assert_eq!(reset.modulus(), Modulus::Mod8);
    assert_eq!(reset.windows.rx.capacity(), 4);
    assert_eq!(effects.indications, vec![Indication::Error { code: ErrorCode::F }]);
}

#[test]
fn a_peers_sabm_at_our_modulus_is_the_link_and_another_modulus_is_refused() {
    let mut ctx =
        ctx_with(NegotiatedParams::defaults_at(Modulus::Mod128)).with_version(Version::V20Plus);
    let awaiting = SabmeSent::new();
    let sabme = remote_to_local::u_command(Unnumbered::Sabme, Poll::Poll);

    // Both called at once, at the same modulus: the request we
    // answer is the link, so our own is abandoned rather than
    // retransmitted into a station that is already up.
    let (mut connected, effects) = up(awaiting.on_peer_same(&mut ctx, &sabme));
    assert_eq!(
        effects.indications,
        vec![Indication::ConnectConfirm],
        "the call we placed is confirmed, by their request"
    );
    let frames = connected.windows.tx.take_frames();
    assert_eq!(
        frames.iter().map(|f| f.control()).collect::<std::vec::Vec<_>>(),
        std::vec![ControlField::U {
            kind: UnnumberedKind::Ua,
            poll_final: PollFinal::Final(Final::Final),
        }],
        "the UA answers the caller, and nothing else is asked"
    );

    // At another modulus the two asked each other for different
    // things: section 6.3.6.2 has both ends enter the disconnected
    // state and send DM, so our own request goes with it.
    let awaiting = SabmeSent::new();
    let sabm = remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll);
    let (Disconnected, effects) = awaiting.on_peer_other(&ctx, &sabm);
    let [answer] = &effects.transmit[..] else {
        panic!("an answer");
    };
    assert_eq!(
        answer.control(),
        ControlField::U { kind: UnnumberedKind::Dm, poll_final: PollFinal::Final(Final::Final) }
    );
    assert_eq!(
        effects.timers,
        Timers::stop(TimerId::T1),
        "our own request is no longer outstanding"
    );
    assert_eq!(
        effects.indications,
        vec![Indication::Disconnect { remote: id("N7LEM") }],
        "the call we placed did not come up"
    );
}

#[test]
fn a_v20_link_that_takes_the_peers_sabm_is_up_at_once() {
    let mut ctx = LinkContext::new(
        id("NJ7P"),
        id("N7LEM"),
        NegotiatedParams::defaults_at(Modulus::Mod8),
        std::num::NonZeroU32::new(1200).unwrap(),
    );
    let awaiting = SabmSent { retry_count: 1, ..SabmSent::new() };
    let sabm = Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Sabm, Poll::Poll);

    let (mut connected, effects) = up(awaiting.on_peer_same(&mut ctx, &sabm));
    assert_eq!(
        effects.indications,
        vec![Indication::ConnectConfirm],
        "the call we placed is confirmed, by their request"
    );
    assert_eq!(effects.timers, all_acknowledged(&ctx), "nothing of ours is outstanding any more");
    let frames = connected.windows.tx.take_frames();
    assert_eq!(frames.len(), 1);
    assert_eq!(
        frames[0].control(),
        ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Final(Final::Final) }
    );
}

/// A link asked for again after an FRMR that comes up on the peer's
/// crossing SABM is as bound as one that comes up on its UA: the peer
/// FRMRing it before taking anything of ours gives it up rather than
/// asking again.
#[test]
fn a_link_asked_for_after_an_frmr_that_comes_up_on_a_crossing_sabm_keeps_its_bound() {
    let mut ctx = link_context();
    let awaiting = SabmSent { asked_again: true, ..SabmSent::new() };
    let sabm = Frame::command_u(ctx.local_id, ctx.remote_id, Unnumbered::Sabm, Poll::Poll);

    let (connected, _) = up(awaiting.on_peer_same(&mut ctx, &sabm));
    assert_eq!(connected.taken, Taken::NothingSinceAskedAgain);
    assert_eq!(
        refused_call(connected.on_frmr(&mut ctx)),
        Effects {
            transmit: vec![Frame::command_u(
                ctx.remote_id,
                ctx.local_id,
                Unnumbered::Disc,
                Poll::Poll,
            )],
            timers: Timers::stop(TimerId::T1).and_stop(TimerId::T3),
            indications: vec![Indication::Error { code: ErrorCode::K }, Indication::Failed],
            round_trip: RoundTrip::None,
        }
    );
}

#[test]
fn an_xid_command_is_answered_with_what_both_agree_on() {
    // A link taken at v2.2 with our defaults; the peer proposes a
    // window of 2 and a smaller I-field.
    let mut ctx = LinkContext::new(
        id("NJ7P"),
        id("N7LEM"),
        NegotiatedParams { max_info_len: 1024, ..NegotiatedParams::defaults_at(Modulus::Mod128) },
        std::num::NonZeroU32::new(1200).unwrap(),
    );
    let mut conn =
        Connected::initial(Recovery::new(RejectMode::Rej, ctx.params.recovery.window_size()));
    let proposed = NegotiatedParams::from(Configured {
        window_size: Mod8Window::new(2).unwrap(),
        max_info_len: NonZeroU16::new(512).unwrap(),
        ..Configured::default()
    });
    let proposed = proposed.at(Modulus::Mod128);
    let mut xid = Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Xid, Poll::Poll);
    xid = xid.with_info(Bytes::from(super::super::xid::XidParams::from_params(&proposed).encode()));

    assert_eq!(conn.on_xid_command(&mut ctx, &xid), WindowEffects::NONE);
    assert_eq!(ctx.params.recovery.window_size().get(), 2, "the smaller window");
    assert_eq!(ctx.params.max_info_len, 512, "the smaller I-field");
    assert_eq!(ctx.params.modulus(), Modulus::Mod128);
    assert_eq!(conn.windows.rx.capacity(), 2, "the receive window takes the size agreed");
    let frames = conn.take_frames();
    let [answer] = &frames[..] else {
        panic!("an XID response");
    };
    assert_eq!(
        answer.control(),
        ControlField::U { kind: UnnumberedKind::Xid, poll_final: PollFinal::Final(Final::Final) }
    );
    assert_eq!(*answer.src_id(), id("NJ7P"));
    assert_eq!(*answer.dst_id(), id("N7LEM"));
    let said = super::super::xid::XidParams::parse(answer.info()).unwrap();
    assert_eq!(
        said.negotiate(&super::super::xid::XidParams::from_params(&proposed))
            .recovery
            .window_size()
            .get(),
        2
    );
}

#[test]
fn modulus_derived_from_seq() {
    // After removing the modulus field, modulus() must be derived
    // from vs.modulus() and agree with vr and va.
    let conn = Connected::initial(Recovery::new(
        RejectMode::Rej,
        WindowSize::new(4, Modulus::Mod8).unwrap(),
    ));
    assert_eq!(conn.modulus(), Modulus::Mod8);

    let conn128 = Connected::initial(Recovery::new(
        RejectMode::Rej,
        WindowSize::new(32, Modulus::Mod128).unwrap(),
    ));
    assert_eq!(conn128.modulus(), Modulus::Mod128);
}

// ================================================================
// Compression tests — derived from TLA+ model traces.
//
// Each test corresponds to a specific counterexample trace
// extracted from ax25_connected.tla, exercising a scenario that
// the model checker verified.  Compression is handled by
// CompressSession above the state machine; take_rx_data returns
// raw (pid, data, effects) for the session layer to interpret.
// ================================================================

fn compressed_no_layer3(data: &[u8]) -> Vec<u8> {
    let mut plaintext = vec![u8::from(urf_protocol::ax25::Pid::NoLayer3)];
    plaintext.extend_from_slice(data);
    super::super::compress::compress(&plaintext).expect("repetitive data should compress")
}

/// Build an inbound I-frame with a specific PID.
fn inbound_i_frame_with_pid(ns: u8, nr: u8, pid: urf_protocol::ax25::Pid, data: &[u8]) -> Frame {
    Frame::command_i(
        id("NJ7P"),
        id("N7LEM"),
        Seq::new(ns, Modulus::Mod8).unwrap(),
        Seq::new(nr, Modulus::Mod8).unwrap(),
        Poll::NoPoll,
        pid,
        Bytes::copy_from_slice(data),
    )
}

/// TLA+ Trace 1: Successful compressed batch delivery.
///
/// Model trace (ws=2):
///   State 2: SABM → Connected
///   State 3: PeerSendsIFrame(N(S)=0, PID=CompressedMore)
///   State 4: PeerSendsIFrame(N(S)=1, PID=CompressedFinal)
///   State 5: SessionConsumes → decompress_buf=1
///   State 6: SessionConsumes → delivered=1, decompress_buf=0
///
/// Concrete: two I-frames form a compressed batch.  The info
/// fields concatenated and decompressed must yield the original
/// PID (0xF0) + data.
#[test]
// Derived from TLA+ model trace.
fn tla_trace1_compressed_batch_delivery() {
    use super::super::compress::{CompressSession, DecompressResult};
    use urf_protocol::ax25::Pid;

    let ctx = link_context();
    let mut conn = default_connected();
    let mut cs = CompressSession::new();

    // Prepare the compressed payload: original PID (0xF0) + data.
    let original_data = b"hello world hello world hello world";
    let compressed = compressed_no_layer3(original_data);

    // Split compressed data into two fragments.
    let (frag0, frag1) = compressed.split_at(compressed.len() / 2);

    // Peer sends CompressedMore (N(S)=0) then CompressedFinal (N(S)=1).
    let _ = conn
        .on_i_frame(&ctx, IFrame::of(&inbound_i_frame_with_pid(0, 0, Pid::CompressedMore, frag0)));
    let _ = conn
        .on_i_frame(&ctx, IFrame::of(&inbound_i_frame_with_pid(1, 0, Pid::CompressedFinal, frag1)));

    // Feed frames through CompressSession: first accumulates, second decompresses.
    let (pid0, data0) = conn.take_rx_data(&ctx).expect("slot 0 occupied");
    assert_eq!(cs.decompress_inbound(pid0, data0), DecompressResult::Accumulating);

    let (pid1, data1) = conn.take_rx_data(&ctx).expect("slot 1 occupied");
    let result = cs.decompress_inbound(pid1, data1);
    assert_eq!(
        result,
        DecompressResult::Decompressed(Pid::NoLayer3, Bytes::from(original_data.as_slice()))
    );

    // No more data.
    assert!(conn.take_rx_data(&ctx).is_none());
}

/// TLA+ Trace 1b: Single-frame compressed batch (no fragments).
///
/// CompressedFinal with no preceding CompressedMore — the batch
/// is a single compressed frame.
#[test]
// Derived from TLA+ model trace.
fn tla_trace1b_single_frame_compressed() {
    use super::super::compress::{CompressSession, DecompressResult};
    use urf_protocol::ax25::Pid;

    let ctx = link_context();
    let mut conn = default_connected();
    let mut cs = CompressSession::new();

    let original_data = b"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let compressed = compressed_no_layer3(original_data);

    let _ = conn.on_i_frame(
        &ctx,
        IFrame::of(&inbound_i_frame_with_pid(0, 0, Pid::CompressedFinal, &compressed)),
    );

    let (pid, data) = conn.take_rx_data(&ctx).expect("slot 0 occupied");
    let result = cs.decompress_inbound(pid, data);
    assert_eq!(
        result,
        DecompressResult::Decompressed(Pid::NoLayer3, Bytes::from(original_data.as_slice()))
    );
}

/// TLA+ Trace 2: Interleaving loses the batch; the link stays up.
///
/// Model trace (ws=1):
///   State 3: PeerSendsIFrame(N(S)=0, PID=CompressedMore)
///   State 4: SessionConsumes → decompress_buf=1
///   State 5: PeerSendsIFrame(N(S)=1, PID=Normal)
///   State 6: SessionConsumes → compression_losses=1, delivered=1,
///            link_state=Connected
///
/// Concrete: CompressedMore then Normal — the batch is lost and the
/// Normal frame is delivered.
#[test]
// Derived from TLA+ model trace.
fn tla_trace2_interleaving_loses_the_batch() {
    use super::super::compress::{CompressSession, DecompressResult, Error as CompressError};
    use urf_protocol::ax25::Pid;

    let ctx = link_context();
    let mut conn = default_connected();
    let mut cs = CompressSession::new();

    // Peer sends CompressedMore (N(S)=0) — accumulates.
    let _ = conn.on_i_frame(
        &ctx,
        IFrame::of(&inbound_i_frame_with_pid(0, 0, Pid::CompressedMore, b"frag")),
    );

    // Peer sends Normal (N(S)=1) — interleaving!
    let _ =
        conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame_with_pid(1, 0, Pid::NoLayer3, b"text")));

    // Feed slot 0 (CompressedMore) — accumulates.
    let (pid0, data0) = conn.take_rx_data(&ctx).expect("slot 0 occupied");
    assert_eq!(cs.decompress_inbound(pid0, data0), DecompressResult::Accumulating);

    // Feed slot 1 (Normal PID while accumulating) — interleaving error.
    let (pid1, data1) = conn.take_rx_data(&ctx).expect("slot 1 occupied");
    assert_eq!(
        cs.decompress_inbound(pid1, data1),
        DecompressResult::Abandoned {
            lost: CompressError::Interleaving,
            then: Bytes::from_static(b"text"),
        },
    );
    // CompressSession buf cleared by error.
    assert!(!cs.is_accumulating());
}

/// TLA+ Trace 3: Accumulation overflow loses the batch.
///
/// Model trace (ws=1, MaxDecompressBuf=2):
///   State 3: PeerSendsIFrame(N(S)=0, PID=CompressedMore) → buf=1
///   State 4: SessionConsumes → decompress_buf=1
///   State 5: PeerSendsIFrame(N(S)=1, PID=CompressedMore) → buf=2
///   State 6: SessionConsumes → decompress_buf=2
///   State 7: PeerSendsIFrame(N(S)=2, PID=CompressedMore) → buf=3 → OVERFLOW
///   State 8: SessionConsumes → compression_losses=1, Connected
///
/// Concrete: too many CompressedMore without a terminating
/// CompressedFinal — overflow bound hit, the batch is lost.
#[test]
// Derived from TLA+ model trace.
fn tla_trace3_accumulation_overflow_loses_the_batch() {
    use super::super::compress::{CompressSession, DecompressResult, Error as CompressError};
    use urf_protocol::ax25::Pid;

    let mut ctx = link_context();
    // Allow large I-frames so Error O doesn't reject them first.
    ctx.params.max_info_len = 8192;
    let mut conn = Connected::initial(Recovery::new(
        RejectMode::Rej,
        WindowSize::new(32, Modulus::Mod128).unwrap(),
    ));
    let mut cs = CompressSession::new();

    // Each frame has a large payload to exceed MAX_ACCUMULATE
    // (65536 bytes) in fewer frames.
    let big_payload = vec![0xAA; 4096];
    // 17 frames x 4096 = 69632 > 65536
    for i in 0u8..17 {
        let frame = Frame::command_i(
            id("NJ7P"),
            id("N7LEM"),
            Seq::new(i, Modulus::Mod128).unwrap(),
            Seq::new(0, Modulus::Mod128).unwrap(),
            Poll::NoPoll,
            Pid::CompressedMore,
            Bytes::from(big_payload.clone()),
        );
        let _ = conn.on_i_frame(&ctx, IFrame::of(&frame));
    }

    // Feed frames through CompressSession — overflow detected.
    let mut saw_error = false;
    while let Some((pid, data)) = conn.take_rx_data(&ctx) {
        match cs.decompress_inbound(pid, data) {
            DecompressResult::Error(CompressError::OutputTooLarge) => {
                saw_error = true;
                break;
            }
            DecompressResult::Accumulating => {}
            other => panic!("unexpected result: {other:?}"),
        }
    }
    assert!(saw_error, "should have detected overflow");
    assert!(!cs.is_accumulating());
}

/// Gap mid-batch recovered by retransmission.
///
/// The model reaches state 7 and no further: its peer never sends a
/// frame again, so the retransmission from state 8 on is this test's.
///
/// Trace (ws=4):
///   State 3: PeerSendsIFrame(N(S)=0, PID=CompressedMore) → recv[0]
///   State 4: PeerLosesFrame(N(S)=1)                      → gap
///   State 5: PeerSendsIFrame(N(S)=2, PID=Normal)         → recv[2]
///   State 6: SessionConsumes(slot 0, CompressedMore)      → buf=1
///   State 7: SessionConsumes blocked (gap at slot 1)      → None
///   State 8: Retransmit N(S)=1, PID=CompressedFinal      → recv[1]
///   State 9: SessionConsumes(slot 1, CompressedFinal)     → deliver, buf=0
///   State 10: SessionConsumes(slot 2, Normal)             → deliver
///
/// Concrete: compressed batch with a gap in the middle.
/// The gap is filled by SREJ retransmission.  Delivery
/// succeeds after the gap is filled.
#[test]
// Derived in part from a TLA+ model trace.
fn tla_trace5_gap_mid_batch_srej_recovery() {
    use super::super::compress::{CompressSession, DecompressResult};
    use urf_protocol::ax25::Pid;

    let ctx = link_context();
    let mut conn = default_connected();
    let mut cs = CompressSession::new();

    // Prepare compressed data — highly repetitive so zlib compresses.
    let original_data = b"ABCABCABCABCABCABCABCABCABCABCABCABCABCABCABCABCABCABCABCABC";
    let compressed = compressed_no_layer3(original_data);

    let (frag0, frag1) = compressed.split_at(compressed.len() / 2);

    // N(S)=0: CompressedMore (first fragment).
    let _ = conn
        .on_i_frame(&ctx, IFrame::of(&inbound_i_frame_with_pid(0, 0, Pid::CompressedMore, frag0)));

    // N(S)=1 is LOST (PeerLosesFrame).  Skip to N(S)=2.

    // N(S)=2: Normal frame (after the batch).
    let _ =
        conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame_with_pid(2, 0, Pid::NoLayer3, b"after")));

    // Slot 0 delivers (CompressedMore) — accumulates in session.
    let (pid0, data0) = conn.take_rx_data(&ctx).expect("slot 0 occupied");
    assert_eq!(cs.decompress_inbound(pid0, data0), DecompressResult::Accumulating);

    // Slot 1 is empty (gap) — returns None.
    assert!(conn.take_rx_data(&ctx).is_none());

    // Retransmission: N(S)=1 arrives with CompressedFinal.
    let _ = conn
        .on_i_frame(&ctx, IFrame::of(&inbound_i_frame_with_pid(1, 0, Pid::CompressedFinal, frag1)));

    // Slot 1 now delivers — completes the compressed batch.
    let (pid1, data1) = conn.take_rx_data(&ctx).expect("slot 1 after gap fill");
    assert_eq!(
        cs.decompress_inbound(pid1, data1),
        DecompressResult::Decompressed(Pid::NoLayer3, Bytes::from(original_data.as_slice())),
    );

    // Slot 2: Normal frame.
    let (pid2, data2) = conn.take_rx_data(&ctx).expect("normal frame after batch");
    assert_eq!(
        cs.decompress_inbound(pid2, data2),
        DecompressResult::Data(Bytes::from_static(b"after"))
    );
}

/// Full TX→RX compression roundtrip using CompressSession.
///
/// TX side: CompressSession compresses, on_data_request sends with compressed PID.
/// RX side: take_rx_data delivers raw frame, CompressSession decompresses.
#[test]
fn tx_rx_compression_roundtrip() {
    use super::super::compress::{CompressSession, DecompressResult};
    use urf_protocol::ax25::Pid;

    let original =
        Bytes::from_static(b"hello world hello world hello world hello world hello world!!");

    // TX side: compress with CompressSession, send via on_data_request.
    let tx_cs = CompressSession::new();
    let sent = tx_cs.compress_outbound(Pid::NoLayer3, &[&original], 256, 4).expect("it compresses");
    let [(pid, payload)] = <[_; 1]>::try_from(sent.frames).expect("one frame");
    assert_eq!(pid, Pid::CompressedFinal);

    let tx_ctx = link_context();
    let mut tx_conn = default_connected();
    tx_conn
        .windows
        .tx
        .send(tx_ctx.local_id, tx_ctx.remote_id, tx_conn.windows.rx.vr(), pid, payload)
        .expect("should accept data");
    let frames = tx_conn.windows.tx.take_frames();
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].pid(), Some(Pid::CompressedFinal));

    // RX side: feed the compressed frame, decompress with CompressSession.
    let rx_ctx = link_context();
    let mut rx_conn = default_connected();
    let mut rx_cs = CompressSession::new();
    let rx_frame = inbound_i_frame_with_pid(0, 0, Pid::CompressedFinal, frames[0].info());
    let _ = rx_conn.on_i_frame(&rx_ctx, IFrame::of(&rx_frame));
    let (rx_pid, rx_data) = rx_conn.take_rx_data(&rx_ctx).expect("slot 0 occupied");
    let result = rx_cs.decompress_inbound(rx_pid, rx_data);
    assert_eq!(result, DecompressResult::Decompressed(Pid::NoLayer3, original));
}

#[test]
fn a_timer_is_named_as_logs_and_metrics_say_it() {
    assert_eq!(TimerId::T1.name(), "T1");
    assert_eq!(TimerId::Lifetime.name(), "lifetime");
    assert_eq!(TimerId::Lifetime.to_string(), "lifetime");
}

// --- The receive and recovery paths, as a mutation run asks ---

/// A modulo-128 I-frame from the peer.
fn inbound_i_frame_128(ns: u8, data: &[u8]) -> Frame {
    Frame::command_i(
        id("NJ7P"),
        id("N7LEM"),
        Seq::new(ns, Modulus::Mod128).unwrap(),
        Seq::zero(Modulus::Mod128),
        Poll::NoPoll,
        urf_protocol::ax25::Pid::NoLayer3,
        Bytes::copy_from_slice(data),
    )
}

/// A modulo-128 supervisory response of ours.
fn response_s_128(ctx: &LinkContext, kind: SupervisoryKind, nr: u8) -> Frame {
    Frame::response_s(
        ctx.remote_id,
        ctx.local_id,
        kind,
        Seq::new(nr, Modulus::Mod128).unwrap(),
        Final::NotFinal,
    )
}

/// An I-frame of exactly N1 octets is taken; only a longer one is
/// error O.
#[test]
fn an_i_frame_of_exactly_n1_octets_is_taken() {
    let ctx = link_context();
    let mut conn = default_connected();
    let effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 0, &[0xAA; 256])));
    assert_eq!(
        effects,
        WindowEffects {
            timers: all_acknowledged(&ctx).and_start(TimerId::T2, Duration::from_millis(500)),
            ..WindowEffects::NONE
        }
    );
    assert_eq!(
        conn.windows.rx.take_next(),
        Some((urf_protocol::ax25::Pid::NoLayer3, Bytes::from(vec![0xAA; 256])))
    );
}

/// An I-frame whose N(R) acknowledges the frame being timed ends
/// its round trip.
#[test]
fn an_i_frame_acknowledging_the_timed_frame_ends_its_round_trip() {
    let ctx = link_context();
    let mut conn = default_connected();
    let effects = conn
        .on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"x"))
        .expect("room to send");
    assert_eq!(effects.round_trip, RoundTrip::Begin);

    let effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(0, 1, b"a")));
    assert_eq!(
        effects,
        WindowEffects {
            timers: all_acknowledged(&ctx).and_start(TimerId::T2, Duration::from_millis(500)),
            round_trip: RoundTrip::End { allowance: Duration::ZERO },
            ..WindowEffects::NONE
        }
    );
}

/// An SREJ has the frame it names sent again, and Karn's rule
/// discards the round trip being timed.
#[test]
fn an_srej_sends_its_frame_again_and_measures_nothing() {
    let ctx = link_context();
    let mut conn = Connected::initial(Recovery::new(
        RejectMode::Srej,
        WindowSize::new(4, Modulus::Mod8).unwrap(),
    ));
    let _ = conn
        .on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"x"))
        .expect("room to send");
    let _ = conn.take_frames();

    let effects =
        conn.on_s_frame(&ctx, SFrame::of(&inbound_s_frame(SupervisoryKind::Srej, 0, false)));
    assert_eq!(effects, WindowEffects { round_trip: RoundTrip::Discard, ..WindowEffects::NONE });
    let [ref again] = conn.take_frames()[..] else {
        panic!("the one frame again");
    };
    assert_eq!(
        again.control(),
        ControlField::I {
            ns: Seq::zero(Modulus::Mod8),
            nr: Seq::zero(Modulus::Mod8),
            poll: Poll::NoPoll,
        }
    );
    assert_eq!(&again.info()[..], b"x");
}

/// The answer to recovery's enquiry that leaves a frame outstanding:
/// the frame goes again, T1 runs on it, and the enquiry's round trip
/// is measured with a data frame's allowance -- 276 octets both ways
/// at 1200 baud and the peer's 500 ms.
#[test]
fn an_enquirys_answer_that_leaves_a_frame_outstanding_still_measures_the_channel() {
    let ctx = link_context();
    let mut conn = default_connected();
    let _ = conn
        .on_data_request(&ctx, urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"x"))
        .expect("room to send");
    let _ = conn.take_frames();
    let (mut recovering, effects) = conn.on_t1_expired(&ctx);
    assert_eq!(effects.round_trip, RoundTrip::Begin);
    let _ = recovering.inner.take_frames();

    let (mut recovering, effects) = recovering
        .on_final_response(&ctx, SFrame::answering(SupervisoryKind::Rr, mod8(0)))
        .recovering();
    assert_eq!(
        effects,
        WindowEffects {
            timers: Timers::start(TimerId::T1, Duration::from_millis(3680)).and_stop(TimerId::T3),
            round_trip: RoundTrip::End { allowance: Duration::from_millis(4180) },
            ..WindowEffects::NONE
        }
    );
    let [ref again] = recovering.inner.take_frames()[..] else {
        panic!("the frame again");
    };
    assert_eq!(&again.info()[..], b"x");
}

/// Four ahead at k = 4 is no frame the peer may send yet, and so a
/// stale copy: RR says where we are, and nothing is rejected.
#[test]
fn a_frame_the_window_ahead_is_a_stale_copy_answered_with_rr() {
    let ctx = link_context();
    let mut conn = default_connected();
    let effects = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(4, 0, b"4")));
    assert_eq!(effects, WindowEffects { timers: all_acknowledged(&ctx), ..WindowEffects::NONE });
    assert_eq!(
        conn.take_frames(),
        vec![local_to_remote::s_response(SupervisoryKind::Rr, 0, Final::NotFinal)]
    );
    assert_ne!(conn.conditions.rejected, Rejected::Rej);
    assert_eq!(conn.windows.rx.occupancy(), 0);
}

/// A gap of eight is asked for frame by frame; a gap of nine falls
/// back to REJ, however large the window.
#[test]
fn a_gap_past_eight_falls_back_to_rej_even_in_a_wide_window() {
    let ctx = link_context();
    let wide = || {
        Connected::initial(Recovery::new(
            RejectMode::Srej,
            WindowSize::new(32, Modulus::Mod128).unwrap(),
        ))
    };

    let mut conn = wide();
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame_128(8, b"8")));
    assert_eq!(
        conn.take_frames(),
        [
            Frame::response_s(
                ctx.remote_id,
                ctx.local_id,
                SupervisoryKind::Srej,
                Seq::zero(Modulus::Mod128),
                Final::Final,
            ),
            response_s_128(&ctx, SupervisoryKind::Srej, 1),
            response_s_128(&ctx, SupervisoryKind::Srej, 2),
            response_s_128(&ctx, SupervisoryKind::Srej, 3),
            response_s_128(&ctx, SupervisoryKind::Srej, 4),
            response_s_128(&ctx, SupervisoryKind::Srej, 5),
            response_s_128(&ctx, SupervisoryKind::Srej, 6),
            response_s_128(&ctx, SupervisoryKind::Srej, 7),
        ]
    );

    let mut conn = wide();
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame_128(9, b"9")));
    assert_eq!(conn.take_frames(), vec![response_s_128(&ctx, SupervisoryKind::Rej, 0)]);
}

/// The PID of the next frame the session may take, and none once
/// it has.
#[test]
fn the_next_frames_pid_is_told_before_it_is_taken() {
    let ctx = link_context();
    let mut conn = default_connected();
    assert_eq!(conn.next_rx_pid(), None);
    let _ = conn.on_i_frame(
        &ctx,
        IFrame::of(&inbound_i_frame_with_pid(0, 0, urf_protocol::ax25::Pid::NetRom, b"n")),
    );
    assert_eq!(conn.next_rx_pid(), Some(urf_protocol::ax25::Pid::NetRom));
    let _ = conn.take_rx_data(&ctx).expect("the frame");
    assert_eq!(conn.next_rx_pid(), None);
}

// --- Parameters and negotiation, as a mutation run asks ---

/// A link context between NJ7P and N7LEM at 1200 baud with `params`.
fn ctx_with(params: NegotiatedParams) -> LinkContext {
    LinkContext::new(id("NJ7P"), id("N7LEM"), params, NonZeroU32::new(1200).unwrap())
}

/// The peer's XID response, saying `params`.
fn xid_response_saying(params: &NegotiatedParams) -> Frame {
    let mut answer = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Xid, Final::Final);
    answer = answer
        .with_info(Bytes::from(super::super::xid::XidParams::capabilities(params, true).encode()));
    answer
}

/// XID has no field for our T2, T3 or XID retry count, so a settled
/// negotiation keeps ours.
#[test]
fn a_settled_negotiation_keeps_our_own_t2_t3_and_xid_retries() {
    let mut ctx = ctx_with(NegotiatedParams::from(Configured {
        t2: Duration::from_millis(250),
        t3: Duration::from_secs(60),
        xid_retries: 3,
        ..Configured::default()
    }));
    let answer = xid_response_saying(&NegotiatedParams::v2_0_defaults());
    let _ = XidSent::new(Order::Figure).on_xid_response(&mut ctx, &answer);
    assert_eq!(ctx.params.resp_delay, Duration::from_millis(250));
    assert_eq!(ctx.params.idle_timeout, Some(Duration::from_secs(60)));
    assert_eq!(ctx.params.xid_max_retries, 3);
}

#[test]
fn a_negotiation_settled_or_not_keeps_what_starts_our_own_retry_count_again() {
    let configured =
        Configured { retries_restart: RetriesRestart::OnProgress, ..Default::default() };
    let mut ctx = ctx_with(NegotiatedParams::from(configured));
    let answer = xid_response_saying(&NegotiatedParams::v2_0_defaults());
    let _ = XidSent::new(Order::Figure).on_xid_response(&mut ctx, &answer);
    assert_eq!(ctx.params.retries_restart, RetriesRestart::OnProgress);
    ctx.settle(NegotiatedParams::defaults_at(Modulus::Mod128));
    assert_eq!(ctx.params.retries_restart, RetriesRestart::OnProgress);
}

/// A peer's XID command on a modulo-128 link that asks for modulo 8
/// does not reopen the modulus.
#[test]
fn an_xid_command_asking_for_another_modulus_is_answered_at_it_and_leaves_the_link_alone() {
    let mut ctx = ctx_with(NegotiatedParams::defaults_at(Modulus::Mod128));
    let mut conn =
        Connected::initial(Recovery::new(RejectMode::Rej, ctx.params.recovery.window_size()));
    let proposed = NegotiatedParams::from(Configured {
        window_size: Mod8Window::new(2).unwrap(),
        max_info_len: NonZeroU16::new(128).unwrap(),
        ..Configured::default()
    });
    let mut xid = Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Xid, Poll::Poll);
    xid = xid.with_info(Bytes::from(super::super::xid::XidParams::from_params(&proposed).encode()));

    assert_eq!(
        conn.on_xid_command(&mut ctx, &xid).indications,
        vec![Indication::ReceiveLimitIgnored { octets: 128 }]
    );
    assert_eq!(
        ctx.params,
        NegotiatedParams {
            recovery: Recovery::new(RejectMode::Rej, WindowSize::new(32, Modulus::Mod128).unwrap()),
            max_info_len: 256,
            ack_timeout: Duration::from_secs(3),
            resp_delay: Duration::from_millis(500),
            idle_timeout: Some(Duration::from_secs(180)),
            max_retries: 10,
            retries_restart: RetriesRestart::WhenRecovered,
            xid_max_retries: 1,
            compression: Compression::Off,
        }
    );
    let frames = conn.take_frames();
    let [answer] = &frames[..] else {
        panic!("an XID response");
    };
    let said = super::super::xid::XidParams::parse(answer.info()).unwrap();
    assert!(!said.supports_mod128(), "the answer says modulo 8");
    assert!(!ctx.negotiated, "the link has settled nothing");
}

/// T1 starts at a longest frame's time both ways, 276 octets each
/// way at 1200 baud, and lengthens to what the channel is measured
/// to need, at most four times that.
#[test]
fn t1_lengthens_to_the_round_trips_the_link_measures() {
    let mut ctx = link_context();
    assert_eq!(ctx.t1(), Duration::from_millis(3680));
    ctx.measured(Duration::from_secs(10));
    assert_eq!(ctx.t1(), Duration::from_millis(14720));
}

/// How much one I-field may hold, and whether the link compresses,
/// are what the negotiation settled.
#[test]
fn a_link_fills_and_compresses_as_its_negotiation_settled() {
    let mut ctx = ctx_with(
        NegotiatedParams::from(Configured {
            max_info_len: NonZeroU16::new(512).unwrap(),
            ..Configured::default()
        })
        .with_compression(true),
    );
    assert_eq!(ctx.max_info_len(), 512);
    assert!(ctx.compression());

    let peer = NegotiatedParams::from(Configured {
        max_info_len: NonZeroU16::new(300).unwrap(),
        ..Configured::default()
    });
    let _ = XidSent::new(Order::Figure).on_xid_response(&mut ctx, &xid_response_saying(&peer));
    assert_eq!(ctx.max_info_len(), 300);
    assert!(!ctx.compression(), "the peer does not compress");
}

/// A peer that says it receives less than AX.25 v2.0's 256 octets is
/// not believed, and the link says so, to be logged.
#[test]
fn a_receive_limit_that_is_not_believed_is_told() {
    let peer = NegotiatedParams::from(Configured {
        max_info_len: NonZeroU16::new(128).unwrap(),
        ..Configured::default()
    });
    let mut ctx = link_context();
    let ConnectRequestResult::Sabme(_, effects) =
        XidSent::new(Order::Figure).on_xid_response(&mut ctx, &xid_response_saying(&peer))
    else {
        panic!("a SABME");
    };
    assert_eq!(ctx.params.max_info_len, 256);
    assert_eq!(effects.indications, vec![Indication::ReceiveLimitIgnored { octets: 128 }]);

    let mut ctx = ctx_with(NegotiatedParams::defaults_at(Modulus::Mod128));
    let mut conn =
        Connected::initial(Recovery::new(RejectMode::Rej, ctx.params.recovery.window_size()));
    let mut xid = remote_to_local::u_command(Unnumbered::Xid, Poll::Poll);
    xid = xid.with_info(Bytes::from(super::super::xid::XidParams::from_params(&peer).encode()));
    let effects = conn.on_xid_command(&mut ctx, &xid);
    assert_eq!(ctx.params.max_info_len, 256);
    assert_eq!(effects.indications, vec![Indication::ReceiveLimitIgnored { octets: 128 }]);
}

/// Section 6.3.2: T1 reverts to the greater of the two offered, and the
/// link waits that long.
#[test]
fn a_negotiated_t1_is_what_the_link_waits() {
    let peer = NegotiatedParams::from(Configured {
        t1: T1::new(Duration::from_secs(10)).unwrap(),
        ..Configured::default()
    });
    let mut ctx = link_context();
    assert_eq!(ctx.t1(), Duration::from_millis(3680));
    let _ = XidSent::new(Order::Figure).on_xid_response(&mut ctx, &xid_response_saying(&peer));
    assert_eq!(ctx.t1(), Duration::from_secs(10));
}

/// An XID on a link whose V(R) has come round to zero with a frame
/// received and not yet taken keeps the windows: replacing them would
/// drop the frame, which the peer was told it had.
#[test]
fn an_xid_after_a_wrap_keeps_a_frame_not_yet_taken() {
    let mut ctx = link_context();
    let mut conn = Connected::initial(Recovery::new(
        RejectMode::Rej,
        WindowSize::new(7, Modulus::Mod8).unwrap(),
    ));
    for ns in 0..7 {
        let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(ns, 0, b"taken")));
        assert!(conn.take_rx_data(&ctx).is_some());
    }
    let _ = conn.on_i_frame(&ctx, IFrame::of(&inbound_i_frame(7, 0, b"unread")));
    assert_eq!(conn.windows.rx.vr(), Seq::new(0, Modulus::Mod8).unwrap());
    let _ = conn.take_frames();

    let _ = conn.on_xid_command(&mut ctx, &remote_to_local::u_command(Unnumbered::Xid, Poll::Poll));

    assert_eq!(
        conn.take_rx_data(&ctx),
        Some((urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"unread")))
    );
}

/// Under `v22` the operator said the station negotiates, so one that
/// will not -- a DM to the XID, an FRMR to it in both orders, or an
/// answer that cannot be read -- fails the call as silence does, rather
/// than being taken for v2.0.
#[test]
fn under_v22_a_station_that_will_not_negotiate_fails_the_call() {
    let refused = || Effects {
        timers: Timers::stop(TimerId::T1),
        indications: vec![Indication::Disconnect { remote: id("N7LEM") }],
        ..Effects::EMPTY
    };
    let v22 = || link_context().with_version(Version::V22);
    let asked = XidSent::new;
    let dm = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Dm, Final::Final);
    let mut unreadable = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Xid, Final::Final);
    unreadable = unreadable.with_info(Bytes::from_static(&[0x00]));

    for result in [
        asked(Order::Figure).on_dm(&mut v22(), &dm),
        asked(Order::Reversed).on_frmr(&mut v22(), &frmr()),
        asked(Order::Figure).on_xid_response(&mut v22(), &unreadable),
    ] {
        let ConnectRequestResult::Refused(Disconnected, effects) = result else {
            panic!("the call fails");
        };
        assert_eq!(effects, refused());
    }

    let ConnectRequestResult::Xid(..) = asked(Order::Figure).on_frmr(&mut v22(), &frmr()) else {
        panic!("an FRMR to the first XID still draws the second");
    };
}

#[test]
fn an_xid_crossing_ours_is_answered_with_what_the_two_offers_settle_on() {
    let peer = NegotiatedParams::from(Configured {
        window_size: Mod8Window::new(2).unwrap(),
        max_info_len: NonZeroU16::new(300).unwrap(),
        t1: T1::new(Duration::from_secs(10)).unwrap(),
        n2: N2::new(3).unwrap(),
        ..Configured::default()
    });
    let ctx = link_context();
    let mut xid = remote_to_local::u_command(Unnumbered::Xid, Poll::Poll);
    xid = xid.with_info(Bytes::from(super::super::xid::XidParams::from_params(&peer).encode()));
    let (_, effects) = XidSent::new(Order::Figure).on_xid_command(&ctx, &xid);
    let [answer] = &effects.transmit[..] else {
        panic!("one answer");
    };
    assert_eq!(
        answer.control(),
        ControlField::U { kind: UnnumberedKind::Xid, poll_final: PollFinal::Final(Final::Final) }
    );
    assert_eq!(
        answer.info()[..],
        [
            0x82, 0x80, 0x00, 0x1B, 0x02, 0x02, 0x21, 0x00, 0x03, 0x03, 0x82, 0xA4, 0x02, 0x06,
            0x04, 0x00, 0x00, 0x08, 0x00, 0x08, 0x01, 0x02, 0x09, 0x04, 0x00, 0x00, 0x27, 0x10,
            0x0A, 0x01, 0x0A
        ]
    );
}

#[test]
fn a_receive_limit_not_believed_is_told_when_the_peers_xid_crosses_ours() {
    let peer = NegotiatedParams::from(Configured {
        max_info_len: NonZeroU16::new(128).unwrap(),
        ..Configured::default()
    });
    let mut xid = remote_to_local::u_command(Unnumbered::Xid, Poll::Poll);
    xid = xid.with_info(Bytes::from(super::super::xid::XidParams::from_params(&peer).encode()));
    let (_, effects) = XidSent::new(Order::Figure).on_xid_command(&link_context(), &xid);
    assert_eq!(effects.indications, vec![Indication::ReceiveLimitIgnored { octets: 128 }]);
}

#[test]
fn a_link_runs_at_the_modulus_its_parameters_settled() {
    assert_eq!(link_context().modulus(), Modulus::Mod8);
    assert_eq!(ctx_with(NegotiatedParams::defaults_at(Modulus::Mod128)).modulus(), Modulus::Mod128);
}

fn window(k: u8) -> crate::seq::Window<127> {
    crate::seq::Window::new(k).unwrap()
}

#[test]
fn what_a_link_asks_for_replaces_what_its_port_is_configured_with() {
    let asked = NegotiatedParams::v2_0_defaults()
        .with_window(window(7))
        .with_max_info_len(NonZeroU16::new(128).unwrap())
        .with_max_retries(NonZeroU8::new(5).unwrap())
        .with_ack_timeout(Duration::from_secs(9))
        .with_resp_delay(Duration::from_secs(1))
        .with_idle_timeout(None)
        .offering_compression(true);
    assert_eq!(
        asked,
        NegotiatedParams {
            recovery: Recovery::new(RejectMode::Rej, WindowSize::new(7, Modulus::Mod8).unwrap()),
            max_info_len: 128,
            ack_timeout: Duration::from_secs(9),
            resp_delay: Duration::from_secs(1),
            idle_timeout: None,
            max_retries: 5,
            retries_restart: RetriesRestart::WhenRecovered,
            xid_max_retries: 1,
            compression: Compression::Offered,
        }
    );
    assert_eq!(
        (asked.ack_timeout(), asked.resp_delay(), asked.idle_timeout(), asked.max_retries()),
        (Duration::from_secs(9), Duration::from_secs(1), None, 5)
    );
    let minute = Duration::from_secs(60);
    assert_eq!(asked.with_idle_timeout(Some(minute)).idle_timeout(), Some(minute));
    let short = NegotiatedParams::v2_0_defaults().with_ack_timeout(Duration::from_millis(400));
    assert_eq!(short.resp_delay, Duration::from_millis(400), "T2 is never longer than T1");
}

#[test]
fn a_window_asked_for_is_as_much_of_it_as_the_modulus_holds() {
    let asked = NegotiatedParams::v2_0_defaults().with_window(window(32));
    assert_eq!(asked.at(Modulus::Mod8).recovery.window_size().get(), 7);
    assert_eq!(asked.at(Modulus::Mod128).recovery.window_size().get(), 32);
}

#[test]
fn a_link_with_t3_off_is_not_supervised() {
    let mut ctx = ctx_with(NegotiatedParams::v2_0_defaults().with_idle_timeout(None));
    let sabm = Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Sabm, Poll::Poll);
    let (_connected, effects) = Disconnected.on_sabm(&mut ctx, &sabm);
    assert_eq!(effects.timers.t3, Some(TimerChange::Stop));
}

#[test]
fn what_is_asked_after_an_xid_goes_no_further_than_the_xid_settled() {
    let mut ctx = ctx_with(NegotiatedParams::v2_0_defaults());
    let settled = NegotiatedParams::v2_0_defaults().with_window(window(3));
    ctx.settle(settled.with_compression(true));
    let more = |params: NegotiatedParams| {
        params
            .with_max_info_len(NonZeroU16::new(1024).unwrap())
            .with_max_retries(NonZeroU8::new(4).unwrap())
            .offering_compression(false)
    };
    ctx.ask(more);
    let mut ctx = ctx.with_window_asked(Some(window(6)));
    assert_eq!((ctx.window().get(), ctx.max_info_len(), ctx.compression()), (3, 256, true));
    assert_eq!(ctx.params.max_retries, 4);
    ctx.window_asked = Some(window(2));
    assert_eq!(ctx.window().get(), 2);
}

#[test]
fn an_n1_asked_for_with_an_answer_bounds_what_is_sent_and_not_what_is_received() {
    let mut ctx = ctx_with(NegotiatedParams::v2_0_defaults());
    ctx.ask(|params| params.with_max_info_len(NonZeroU16::new(128).unwrap()));
    assert_eq!(ctx.max_info_len(), 128);

    let mut conn = default_connected();
    let heard = |info: &[u8], ns| {
        IFrame::of(&inbound_i_frame_with_pid(ns, 0, urf_protocol::ax25::Pid::NoLayer3, info))
    };
    let effects = conn.on_i_frame(&ctx, heard(&[0xAA; 256], 0));
    assert_eq!(effects.indications, vec![]);
    assert_eq!(conn.windows.rx.take_next().map(|(_, info)| info.len()), Some(256));
    let effects = conn.on_i_frame(&ctx, heard(&[0xAA; 257], 1));
    let code = ErrorCode::O { octets: 257, limit: 256 };
    assert_eq!(effects.indications, vec![Indication::Error { code }]);

    ctx.ask(|params| params.with_max_retries(NonZeroU8::new(4).unwrap()));
    assert_eq!(ctx.max_info_len(), 128, "another option leaves it");
    ctx.start_over(Modulus::Mod8);
    assert_eq!(ctx.max_info_len(), 128, "and so does the link starting over");
    ctx.settle(NegotiatedParams::v2_0_defaults().with_max_info_len(NonZeroU16::new(64).unwrap()));
    assert_eq!(ctx.max_info_len(), 64, "the peer takes no more");
}

#[test]
fn a_station_told_no_limit_may_send_256_octets_to_a_link_whose_own_n1_is_less() {
    let short = NegotiatedParams::v2_0_defaults().with_max_info_len(NonZeroU16::new(128).unwrap());
    let mut ctx = ctx_with(short);
    let silent = no_negotiation(&mut ctx);
    assert!(matches!(silent, ConnectRequestResult::Sabm(..)));
    assert_eq!(ctx.max_info_len(), 128, "a peer that does not negotiate raises nothing");

    let mut ctx = ctx_with(short);
    let sabm = remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll);
    let (mut conn, _) = Disconnected.on_sabm(&mut ctx, &sabm);
    let heard = |octets: usize, ns| {
        let pid = urf_protocol::ax25::Pid::NoLayer3;
        IFrame::of(&inbound_i_frame_with_pid(ns, 0, pid, &vec![0xAA; octets]))
    };
    assert_eq!(conn.on_i_frame(&ctx, heard(256, 0)).indications, vec![]);
    let effects = conn.on_i_frame(&ctx, heard(257, 1));
    let code = ErrorCode::O { octets: 257, limit: 256 };
    assert_eq!(effects.indications, vec![Indication::Error { code }]);
    assert_eq!(ctx.max_info_len(), 128);
}

#[test]
fn a_window_narrowed_on_a_link_stays_so_when_the_peers_xid_changes_the_windows() {
    let of = |k| NegotiatedParams::v2_0_defaults().with_window(window(k));
    let resized = |from: u8, to: u8, narrowed: Option<u8>| {
        let mut ctx = ctx_with(of(7)).with_window_asked(narrowed.map(window));
        let mut windows = Windows::new(of(from).recovery.window_size());
        ctx.settle(of(to));
        windows.resize(&ctx);
        (windows.tx.at_once().get(), windows.rx.capacity())
    };
    assert_eq!([None, Some(2), Some(5)].map(|k| resized(7, 4, k)), [(4, 4), (2, 4), (4, 4)]);
    assert_eq!([None, Some(2), Some(5)].map(|k| resized(4, 7, k)), [(7, 7), (2, 7), (5, 7)]);
}

#[test]
fn an_n1_asked_for_leaves_what_the_link_receives_as_its_port_and_its_xid_have_it() {
    let n1 = |octets| NonZeroU16::new(octets).unwrap();
    let mut ctx = ctx_with(NegotiatedParams::v2_0_defaults().with_max_info_len(n1(512)));
    ctx.ask(|params| params.with_max_info_len(n1(300)));
    assert_eq!((ctx.max_info_len(), ctx.receive_limit()), (300, 512));
    ctx.start_over(Modulus::Mod8);
    assert_eq!((ctx.max_info_len(), ctx.receive_limit()), (300, 512));
}

fn i_frame_of(octets: usize, ns: u8) -> IFrame {
    let pid = urf_protocol::ax25::Pid::X25Plp;
    IFrame::of(&inbound_i_frame_with_pid(ns, 0, pid, &vec![0xAA; octets]))
}

#[test]
fn a_link_that_takes_260_octets_where_n1_is_256_takes_260_and_answers_261_with_error_o() {
    let ctx = link_context().with_least_receive_limit(260);
    let mut conn = default_connected();
    assert_eq!(conn.on_i_frame(&ctx, i_frame_of(260, 0)).indications, vec![]);
    assert_eq!(conn.windows.rx.take_next().map(|(_, info)| info.len()), Some(260));
    let effects = conn.on_i_frame(&ctx, i_frame_of(261, 1));
    let code = ErrorCode::O { octets: 261, limit: 260 };
    assert_eq!(effects.indications, vec![Indication::Error { code }]);
    assert!(conn.windows.rx.take_next().is_none());
    assert_eq!((ctx.max_info_len(), ctx.receive_limit()), (256, 260));
}

#[test]
fn a_least_receive_limit_below_256_leaves_the_link_taking_256() {
    assert_eq!(link_context().with_least_receive_limit(128).receive_limit(), 256);
}

#[test]
fn a_link_that_takes_260_octets_tells_the_peer_in_its_xid_that_it_takes_256() {
    let asked = |mut ctx: LinkContext| {
        let ConnectRequestResult::Xid(_, effects) = Disconnected.on_connect_request(&mut ctx)
        else {
            panic!("auto negotiates first");
        };
        super::super::xid::XidParams::parse(effects.transmit[0].info()).unwrap()
    };
    let said = asked(link_context().with_least_receive_limit(260));
    assert_eq!(said.i_field_length_rx, 256);
    assert_eq!(said, asked(link_context()));
}

#[test]
fn error_o_says_how_long_the_field_was_and_what_the_link_takes() {
    assert_eq!(
        ErrorCode::O { octets: 261, limit: 260 }.to_string(),
        "O: an I field of 261 octets, longer than the 260 the link takes"
    );
}

#[test]
fn a_link_says_the_round_trip_it_has_measured() {
    let mut ctx = link_context();
    assert_eq!(ctx.round_trip(), None);
    ctx.measured(Duration::from_secs(10));
    assert_eq!(ctx.round_trip(), Some(Duration::from_secs(10)));
}
