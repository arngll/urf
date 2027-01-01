// SPDX-License-Identifier: ISC

use std::num::NonZeroU16;
use std::time::Duration;

use bytes::Bytes;
use urf::ax25::codec::xid::Order;
use urf::ax25::codec::{Frame, Unnumbered};
use urf_protocol::ax25::{Final, Modulus, Pid, Poll, Seq, SupervisoryKind, UnnumberedKind};

use super::super::recovery::Recovery;
use super::super::state::{
    Compression, Dama, Effects, ErrorCode, Indication, Lesson, LinkContext, NegotiatedParams,
    Opening, RejectMode, RetriesRestart, RoundTrip, TimerId, Timers, Version, WindowSize,
};
use super::opening_tests::{answered, calls, commands, station, unanswered};
use super::{Disconnected, Event, Link};
use crate::tests::fixtures::{SLAVE, local, remote, remote_to_local};

const T1: Duration = Duration::from_millis(3680);
const XID_WAIT: Duration = Duration::from_millis(1140);
const T3: Duration = Duration::from_secs(180);

fn xid(functions: [u8; 3], window: u8) -> Bytes {
    let [a, b, c] = functions;
    Bytes::from(vec![
        0x82, 0x80, 0x00, 0x1B, //
        0x02, 0x02, 0x21, 0x00, //
        0x03, 0x03, a, b, c, //
        0x06, 0x04, 0x00, 0x00, 0x08, 0x00, //
        0x08, 0x01, window, //
        0x09, 0x04, 0x00, 0x00, 0x0B, 0xB8, //
        0x0A, 0x01, 0x0A,
    ])
}

pub(super) const EVERY_REJECT_AT_128: [u8; 3] = [0x86, 0xA8, 0x22];
pub(super) const SREJ_LISTS_AT_128: [u8; 3] = [0x84, 0xA8, 0x22];
pub(super) const REJ_AT_8: [u8; 3] = [0x82, 0xA4, 0x02];

#[test]
fn a_station_is_asked_what_it_can_do_with_the_xid_a_call_to_it_begins_with() {
    let ctx = station(Version::Auto);
    assert_eq!(ctx.xid_command(Order::Figure), our_xid());
    let linbpqs = ctx.xid_command(Order::Reversed);
    assert_eq!(*linbpqs.info(), xid([0x22, 0xAC, 0x86], 4));
}

fn our_xid() -> Frame {
    Frame::command_u(remote(), local(), Unnumbered::Xid, Poll::Poll)
        .with_info(xid(EVERY_REJECT_AT_128, 32))
}

pub(super) fn response(functions: [u8; 3], window: u8, f: Final) -> Frame {
    remote_to_local::u_response(Unnumbered::Xid, f).with_info(xid(functions, window))
}

pub(super) fn hears(link: Link, ctx: &mut LinkContext, frame: Frame) -> (Link, Effects) {
    link.handle(ctx, Event::FrameReceived(frame))
}

fn negotiating(ctx: &mut LinkContext) -> Link {
    let (link, asked) = calls(ctx);
    assert_eq!(asked, [UnnumberedKind::Sabme]);
    let (link, _) = answered(ctx, link, Unnumbered::Ua);
    assert_eq!(link.to_string(), "Negotiating");
    link
}

fn writes(link: Link, ctx: &mut LinkContext, text: &'static [u8]) -> (Link, Effects) {
    link.handle(ctx, Event::DataRequest(Pid::NoLayer3, Bytes::from_static(text)))
}

fn seq(value: u8) -> Seq {
    Seq::new(value, Modulus::Mod128).unwrap()
}

fn peers_i(ns: u8, poll: Poll) -> Frame {
    let text = Bytes::from_static(b"theirs");
    Frame::command_i(local(), remote(), seq(ns), seq(0), poll, Pid::NoLayer3, text)
}

fn our_i(ns: u8, nr: u8, text: &'static [u8]) -> Frame {
    let text = Bytes::from_static(text);
    Frame::command_i(remote(), local(), seq(ns), seq(nr), Poll::NoPoll, Pid::NoLayer3, text)
}

fn our_rr(nr: u8, f: Final) -> Frame {
    Frame::response_s(remote(), local(), SupervisoryKind::Rr, seq(nr), f)
}

fn up_and_asking() -> Effects {
    Effects {
        transmit: vec![our_xid()],
        timers: Timers::start(TimerId::T1, XID_WAIT).and_stop(TimerId::T3),
        indications: vec![Indication::ConnectConfirm],
        round_trip: RoundTrip::None,
        lesson: None,
    }
}

fn negotiation_over() -> Effects {
    Effects { timers: Timers::stop(TimerId::T1).and_start(TimerId::T3, Some(T3)), ..Effects::EMPTY }
}

fn settled_with_a_window_of(window: u8) -> NegotiatedParams {
    NegotiatedParams {
        recovery: Recovery::new(
            RejectMode::SrejMultiframe,
            WindowSize::new(window, Modulus::Mod128).unwrap(),
        ),
        max_info_len: NonZeroU16::new(256).unwrap(),
        ack_timeout: Duration::from_millis(3000),
        resp_delay: Duration::from_millis(500),
        idle_timeout: Some(T3),
        max_retries: 10,
        retries_restart: RetriesRestart::WhenRecovered,
        missing_frame_limit: None,
        xid_max_retries: 1,
        compression: Compression::Off,
    }
}

#[test]
fn under_auto_a_ua_to_the_tentative_sabme_brings_the_link_up_and_asks_an_xid_on_it() {
    for refused_first in [false, true] {
        let mut ctx = station(Version::Auto);
        let (link, _) = calls(&mut ctx);
        let (link, asked, _) = unanswered(&mut ctx, link, 2);
        assert_eq!(asked, [UnnumberedKind::Xid, UnnumberedKind::Sabme]);
        let link = if refused_first { answered(&mut ctx, link, Unnumbered::Dm).0 } else { link };
        let (link, effects) = answered(&mut ctx, link, Unnumbered::Ua);
        assert_eq!(link.to_string(), "Negotiating");
        assert_eq!(effects, up_and_asking());
        assert_eq!(ctx.params, NegotiatedParams::defaults_at(Modulus::Mod128));
    }
}

#[test]
fn a_station_named_v22_minus_is_called_with_sabme_and_asked_an_xid_once_the_link_is_up() {
    let mut ctx = station(Version::V22Minus);
    let (link, asked) = calls(&mut ctx);
    assert_eq!((link.to_string().as_str(), asked), ("SabmeSent", vec![UnnumberedKind::Sabme]));
    let (link, effects) = answered(&mut ctx, link, Unnumbered::Ua);
    assert_eq!(link.to_string(), "Negotiating");
    assert_eq!(effects, up_and_asking());
}

#[test]
fn a_station_named_v22_minus_that_refuses_the_sabme_or_ignores_it_ends_the_call() {
    for refusal in [Unnumbered::Dm, Unnumbered::Frmr] {
        let mut ctx = station(Version::V22Minus);
        let (link, _) = calls(&mut ctx);
        let (link, effects) = answered(&mut ctx, link, refusal);
        assert_eq!(link.to_string(), "Disconnected");
        assert_eq!(effects.transmit, []);
        assert_eq!(effects.indications, [Indication::Disconnect { remote: remote() }]);
    }
    let mut ctx = station(Version::V22Minus);
    let (link, _) = calls(&mut ctx);
    let (link, asked, last) = unanswered(&mut ctx, link, 10);
    assert_eq!(
        (link.to_string().as_str(), asked),
        ("Disconnected", vec![UnnumberedKind::Sabme; 9])
    );
    assert_eq!(last.indications, [Indication::Error { code: ErrorCode::G }]);
}

#[test]
fn a_sabme_that_crosses_ours_makes_a_link_that_asks_an_xid() {
    let mut ctx = station(Version::V22Minus);
    let (link, _) = calls(&mut ctx);
    let sabme = remote_to_local::u_command(Unnumbered::Sabme, Poll::Poll);
    let (link, effects) = hears(link, &mut ctx, sabme);
    assert_eq!(link.to_string(), "Negotiating");
    let ua = Frame::response_u(remote(), local(), Unnumbered::Ua, Final::Final);
    assert_eq!(effects, Effects { transmit: vec![ua, our_xid()], ..up_and_asking() });
}

#[test]
fn a_write_waits_for_the_response_and_goes_once_what_it_agrees_is_in_force() {
    let mut ctx = station(Version::V22Minus);
    let link = negotiating(&mut ctx);
    let (link, effects) = writes(link, &mut ctx, b"one");
    let refused =
        Indication::DataRequestRejected { pid: Pid::NoLayer3, data: Bytes::from_static(b"one") };
    assert_eq!(effects, Effects { indications: vec![refused], ..Effects::EMPTY });

    let (link, effects) = hears(link, &mut ctx, response(SREJ_LISTS_AT_128, 2, Final::Final));
    assert_eq!((link.to_string().as_str(), effects), ("Connected", negotiation_over()));
    assert_eq!(ctx.params, settled_with_a_window_of(2));
    assert!(ctx.segments());

    let (link, effects) = writes(link, &mut ctx, b"one");
    assert_eq!(effects.transmit, [our_i(0, 0, b"one")]);
    assert_eq!(effects.timers, Timers::start(TimerId::T1, T1).and_stop(TimerId::T3));
    let (link, effects) = writes(link, &mut ctx, b"two");
    assert_eq!(effects.transmit, [our_i(1, 0, b"two")]);
    let (_, effects) = writes(link, &mut ctx, b"three");
    assert_eq!(effects.transmit, []);
}

#[test]
fn an_xid_nobody_answers_on_a_link_is_asked_twice_and_the_link_stays_up_on_its_defaults() {
    let mut ctx = station(Version::V22Minus);
    let link = negotiating(&mut ctx);
    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!(link.to_string(), "Negotiating");
    assert_eq!(effects, Effects { indications: vec![], ..up_and_asking() });

    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!((link.to_string().as_str(), effects), ("Connected", negotiation_over()));
    assert_eq!(ctx.params, NegotiatedParams::defaults_at(Modulus::Mod128));
    assert!(!ctx.segments());
    let (_, effects) = writes(link, &mut ctx, b"one");
    assert_eq!(effects.transmit, [our_i(0, 0, b"one")]);
}

#[test]
fn a_response_that_cannot_be_read_or_names_modulo_8_ends_the_wait_and_changes_nothing() {
    let unreadable = remote_to_local::u_response(Unnumbered::Xid, Final::Final)
        .with_info(Bytes::from_static(&[0x00]));
    for answer in [unreadable, response(REJ_AT_8, 4, Final::Final)] {
        let mut ctx = station(Version::V22Minus);
        let link = negotiating(&mut ctx);
        let (link, effects) = hears(link, &mut ctx, answer);
        assert_eq!((link.to_string().as_str(), effects), ("Connected", negotiation_over()));
        assert_eq!(ctx.params, NegotiatedParams::defaults_at(Modulus::Mod128));
        assert!(!ctx.segments());
    }
}

#[test]
fn a_station_silent_to_the_xid_before_the_link_is_told_of_when_it_answers_the_one_on_it() {
    let told = [Indication::XidAnsweredOnlyOnTheLink];
    for (version, silent, refused, expected) in [
        (Version::Auto, 2, false, &told[..]),
        (Version::Auto, 2, true, &told[..]),
        (Version::Auto, 1, true, &[]),
        (Version::V22Minus, 0, false, &[]),
    ] {
        let mut ctx = station(version);
        let (link, _) = calls(&mut ctx);
        let (link, _, _) = unanswered(&mut ctx, link, silent);
        let link = if refused { answered(&mut ctx, link, Unnumbered::Dm).0 } else { link };
        let (link, _) = answered(&mut ctx, link, Unnumbered::Ua);
        let (link, effects) = hears(link, &mut ctx, response(SREJ_LISTS_AT_128, 2, Final::Final));
        assert_eq!(link.to_string(), "Connected");
        assert_eq!(effects.indications, expected, "{version:?} {silent} {refused}");
    }
}

#[test]
fn a_station_that_never_answers_an_xid_is_not_told_of_and_a_second_call_starts_afresh() {
    let mut ctx = station(Version::Auto);
    let (link, _) = calls(&mut ctx);
    let (link, _, _) = unanswered(&mut ctx, link, 2);
    let (link, _) = answered(&mut ctx, link, Unnumbered::Ua);
    let (link, _, last) = unanswered(&mut ctx, link, 2);
    let taught =
        Effects { lesson: Some(Lesson::Negotiated(Opening::V20Plus)), ..negotiation_over() };
    assert_eq!((link.to_string().as_str(), last), ("Connected", taught));

    let (link, _) = answered(&mut ctx, link, Unnumbered::Dm);
    let (link, _) = link.handle(&mut ctx, Event::ConnectRequest);
    let (link, _) = answered(&mut ctx, link, Unnumbered::Dm);
    let (link, _) = answered(&mut ctx, link, Unnumbered::Ua);
    let (_, effects) = hears(link, &mut ctx, response(SREJ_LISTS_AT_128, 2, Final::Final));
    let taught =
        Effects { lesson: Some(Lesson::Negotiated(Opening::V22Minus)), ..negotiation_over() };
    assert_eq!(effects, taught);
}

#[test]
fn a_response_with_f_clear_is_error_d_and_the_xid_stays_out() {
    let mut ctx = station(Version::V22Minus);
    let link = negotiating(&mut ctx);
    let (link, effects) = hears(link, &mut ctx, response(SREJ_LISTS_AT_128, 2, Final::NotFinal));
    assert_eq!(link.to_string(), "Negotiating");
    let error = Indication::Error { code: ErrorCode::D };
    assert_eq!(effects, Effects { indications: vec![error], ..Effects::EMPTY });
    assert_eq!(ctx.params, NegotiatedParams::defaults_at(Modulus::Mod128));
}

#[test]
fn the_peers_frames_are_taken_and_acknowledged_while_our_xid_is_out() {
    let mut ctx = station(Version::V22Minus);
    let link = negotiating(&mut ctx);
    let (mut link, effects) = hears(link, &mut ctx, peers_i(0, Poll::NoPoll));
    assert_eq!(
        effects,
        Effects {
            timers: Timers::start(TimerId::T2, Duration::from_millis(500)),
            ..Effects::EMPTY
        }
    );
    let (_, data, _) = link.take_rx_data(&ctx).expect("the peer's frame");
    assert_eq!(&data[..], b"theirs");
    let (link, effects) = link.handle(&mut ctx, Event::T2Expired);
    let acknowledged = our_rr(1, Final::NotFinal);
    assert_eq!(effects, Effects { transmit: vec![acknowledged], ..Effects::EMPTY });

    let (link, effects) = hears(link, &mut ctx, peers_i(1, Poll::Poll));
    assert_eq!(effects.transmit, [our_rr(2, Final::Final)]);
    let enquiry = Frame::command_s(local(), remote(), SupervisoryKind::Rr, seq(0), Poll::Poll);
    let (link, effects) = hears(link, &mut ctx, enquiry);
    let answer = our_rr(2, Final::Final);
    assert_eq!(effects, Effects { transmit: vec![answer], ..Effects::EMPTY });
    assert_eq!(link.to_string(), "Negotiating");

    let (link, _) = hears(link, &mut ctx, response(SREJ_LISTS_AT_128, 2, Final::Final));
    let (_, effects) = writes(link, &mut ctx, b"one");
    assert_eq!(effects.transmit, [our_i(0, 2, b"one")]);
}

#[test]
fn a_frame_outside_the_window_while_our_xid_is_out_draws_rr_when_polled_and_else_nothing() {
    let mut ctx = station(Version::V22Minus);
    let link = negotiating(&mut ctx);
    let (link, _) = hears(link, &mut ctx, peers_i(0, Poll::NoPoll));
    let (link, effects) = hears(link, &mut ctx, peers_i(0, Poll::NoPoll));
    assert_eq!(effects, Effects::EMPTY);
    let (link, effects) = hears(link, &mut ctx, peers_i(0, Poll::Poll));
    assert_eq!(effects, Effects { transmit: vec![our_rr(1, Final::Final)], ..Effects::EMPTY });
    assert_eq!(link.to_string(), "Negotiating");
}

#[test]
fn a_peer_busy_while_our_xid_is_out_is_asked_a_t1_after_the_negotiation_ends() {
    let mut ctx = station(Version::V22Minus);
    let link = negotiating(&mut ctx);
    let rnr = Frame::response_s(local(), remote(), SupervisoryKind::Rnr, seq(0), Final::NotFinal);
    let (link, effects) = hears(link, &mut ctx, rnr);
    assert_eq!((link.to_string().as_str(), effects), ("Negotiating", Effects::EMPTY));

    let (link, effects) = hears(link, &mut ctx, response(SREJ_LISTS_AT_128, 2, Final::Final));
    assert_eq!(link.to_string(), "Connected");
    let timers = Timers::start(TimerId::T1, T1).and_stop(TimerId::T3);
    assert_eq!(effects, Effects { timers, ..Effects::EMPTY });

    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!(link.to_string(), "TimerRecovery");
    let enquiry = Frame::command_s(remote(), local(), SupervisoryKind::Rr, seq(0), Poll::Poll);
    assert_eq!(effects.transmit, [enquiry]);
}

#[test]
fn an_frmr_to_the_xid_asks_for_the_link_again_and_the_link_that_comes_up_asks_none() {
    let mut ctx = station(Version::V22Minus);
    let link = negotiating(&mut ctx);
    let (link, effects) = answered(&mut ctx, link, Unnumbered::Frmr);
    assert_eq!(
        (link.to_string().as_str(), commands(&effects)),
        ("AwaitingRelease", vec![UnnumberedKind::Disc])
    );
    let (link, effects) = answered(&mut ctx, link, Unnumbered::Ua);
    assert_eq!(
        (link.to_string().as_str(), commands(&effects)),
        ("SabmeSent", vec![UnnumberedKind::Sabme])
    );
    let (link, effects) = answered(&mut ctx, link, Unnumbered::Ua);
    assert_eq!(link.to_string(), "Connected");
    assert_eq!(
        effects,
        Effects { indications: vec![Indication::ConnectConfirm], ..negotiation_over() }
    );
}

#[test]
fn an_i_field_longer_than_n1_while_our_xid_is_out_has_the_link_established_again() {
    let mut ctx = station(Version::V22Minus);
    let link = negotiating(&mut ctx);
    let info = Bytes::from(vec![0xAA; 257]);
    let long =
        Frame::command_i(local(), remote(), seq(0), seq(0), Poll::NoPoll, Pid::NoLayer3, info);
    let (link, effects) = hears(link, &mut ctx, long);
    assert_eq!(
        (link.to_string().as_str(), commands(&effects)),
        ("AwaitingRelease", vec![UnnumberedKind::Disc])
    );
    let code = ErrorCode::O { octets: 257, limit: 256 };
    assert_eq!(effects.indications, [Indication::Error { code }]);
}

#[test]
fn a_dm_while_our_xid_is_out_ends_the_link_and_so_does_a_disc() {
    let down = Timers::stop(TimerId::T1).and_stop(TimerId::T3);
    let mut ctx = station(Version::V22Minus);
    let link = negotiating(&mut ctx);
    let (link, effects) = answered(&mut ctx, link, Unnumbered::Dm);
    assert_eq!(link.to_string(), "Disconnected");
    assert_eq!(
        effects,
        Effects {
            timers: down,
            indications: vec![Indication::NoLink { remote: remote() }],
            ..Effects::EMPTY
        }
    );

    let mut ctx = station(Version::V22Minus);
    let link = negotiating(&mut ctx);
    let disc = remote_to_local::u_command(Unnumbered::Disc, Poll::Poll);
    let (link, effects) = hears(link, &mut ctx, disc);
    assert_eq!(link.to_string(), "Disconnected");
    assert_eq!(
        effects,
        Effects {
            transmit: vec![Frame::response_u(remote(), local(), Unnumbered::Ua, Final::Final)],
            timers: down,
            indications: vec![Indication::Disconnect { remote: remote() }],
            ..Effects::EMPTY
        }
    );
}

#[test]
fn the_peers_own_xid_is_answered_and_settled_while_ours_stays_out() {
    let mut ctx = station(Version::V22Minus);
    let link = negotiating(&mut ctx);
    let command = remote_to_local::u_command(Unnumbered::Xid, Poll::Poll)
        .with_info(xid(EVERY_REJECT_AT_128, 7));
    let (link, effects) = hears(link, &mut ctx, command);
    assert_eq!(link.to_string(), "Negotiating");
    let answer = Frame::response_u(remote(), local(), Unnumbered::Xid, Final::Final)
        .with_info(xid(SREJ_LISTS_AT_128, 7));
    assert_eq!(effects, Effects { transmit: vec![answer], ..Effects::EMPTY });
    assert_eq!(ctx.params, settled_with_a_window_of(7));

    let (link, effects) = hears(link, &mut ctx, response(SREJ_LISTS_AT_128, 7, Final::Final));
    assert_eq!((link.to_string().as_str(), effects), ("Connected", negotiation_over()));
    assert_eq!(ctx.params, settled_with_a_window_of(7));
}

#[test]
fn a_session_that_hangs_up_while_our_xid_is_out_releases_the_link() {
    let mut ctx = station(Version::V22Minus);
    let link = negotiating(&mut ctx);
    let (link, effects) = link.handle(&mut ctx, Event::DisconnectRequest);
    assert_eq!(link.to_string(), "AwaitingRelease");
    assert_eq!(commands(&effects), [UnnumberedKind::Disc]);
    assert_eq!(effects.timers, Timers::start(TimerId::T1, T1).and_stop(TimerId::T3));
}

#[test]
fn a_dama_master_heard_while_our_xid_is_out_ends_the_negotiation() {
    let mut ctx = station(Version::V22Minus).with_dama_slave(SLAVE);
    let link = negotiating(&mut ctx);
    let (link, _) = hears(link, &mut ctx, peers_i(0, Poll::NoPoll).as_dama_master());
    assert_eq!(link.to_string(), "Connected");
    assert_eq!(ctx.dama(), Dama::UnderMaster { slave: SLAVE, unanswered: 0 });
}

#[test]
fn no_other_link_asks_an_xid_once_it_is_up() {
    let first_xid_answered = |ctx: &mut LinkContext, link: Link| {
        hears(link, ctx, response(EVERY_REJECT_AT_128, 32, Final::Final)).0
    };
    for version in [Version::V20, Version::V20Plus, Version::V22, Version::Auto] {
        let mut ctx = station(version);
        let (link, asked) = calls(&mut ctx);
        let link =
            if asked == [UnnumberedKind::Xid] { first_xid_answered(&mut ctx, link) } else { link };
        let (link, effects) = answered(&mut ctx, link, Unnumbered::Ua);
        assert_eq!((link.to_string().as_str(), effects.transmit), ("Connected", vec![]));
    }

    for version in [Version::Auto, Version::V22Minus] {
        for call in [Unnumbered::Sabm, Unnumbered::Sabme] {
            let mut ctx = station(version);
            let link = Link::Disconnected(Disconnected);
            let (link, effects) =
                hears(link, &mut ctx, remote_to_local::u_command(call, Poll::Poll));
            assert_eq!(link.to_string(), "Connected");
            let ua = Frame::response_u(remote(), local(), Unnumbered::Ua, Final::Final);
            assert_eq!(effects.transmit, [ua]);
        }
    }

    let mut ctx = station(Version::Auto);
    let (link, _) = calls(&mut ctx);
    let (link, _, _) = unanswered(&mut ctx, link, 2);
    let (link, _) = answered(&mut ctx, link, Unnumbered::Dm);
    let (link, asked, _) = unanswered(&mut ctx, link, 1);
    assert_eq!(asked, [UnnumberedKind::Sabm]);
    let (link, effects) = answered(&mut ctx, link, Unnumbered::Ua);
    assert_eq!((link.to_string().as_str(), effects.transmit), ("Connected", vec![]));
}

#[test]
fn a_second_call_asks_its_own_xid_though_the_first_was_answered() {
    let mut ctx = station(Version::V22Minus);
    let link = negotiating(&mut ctx);
    let (link, _) = hears(link, &mut ctx, response(SREJ_LISTS_AT_128, 2, Final::Final));
    let (link, _) = answered(&mut ctx, link, Unnumbered::Dm);
    let (link, asked) = {
        let (link, effects) = link.handle(&mut ctx, Event::ConnectRequest);
        (link, commands(&effects))
    };
    assert_eq!(asked, [UnnumberedKind::Sabme]);
    let (link, _) = answered(&mut ctx, link, Unnumbered::Ua);
    assert_eq!(link.to_string(), "Negotiating");
}

#[test]
fn t3_leaves_the_negotiation_as_it_is() {
    let mut ctx = station(Version::V22Minus);
    let link = negotiating(&mut ctx);
    let (link, effects) = link.handle(&mut ctx, Event::T3Expired);
    assert_eq!((link.to_string().as_str(), effects), ("Negotiating", Effects::EMPTY));
}

#[test]
fn a_connect_request_on_a_link_that_negotiates_starts_it_over_with_no_second_xid() {
    let mut ctx = station(Version::V22Minus);
    let link = negotiating(&mut ctx);
    let (link, effects) = link.handle(&mut ctx, Event::ConnectRequest);
    assert_eq!(commands(&effects), [UnnumberedKind::Disc]);
    let (link, effects) = answered(&mut ctx, link, Unnumbered::Ua);
    assert_eq!(commands(&effects), [UnnumberedKind::Sabme]);
    let (link, _) = answered(&mut ctx, link, Unnumbered::Ua);
    assert_eq!(link.to_string(), "Connected");
}

#[test]
fn a_link_that_asks_an_xid_counts_the_tries_of_the_xid() {
    let mut ctx = station(Version::V22Minus);
    let link = negotiating(&mut ctx);
    assert_eq!(link.tries(), 0);
    let (link, _) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!(link.to_string(), "Negotiating");
    assert_eq!(link.tries(), 1);
}
