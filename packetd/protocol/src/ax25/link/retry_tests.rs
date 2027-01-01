// SPDX-License-Identifier: ISC

use std::num::NonZeroU32;

use bytes::Bytes;
use urf::ax25::codec::{Frame, Unnumbered};
use urf_protocol::ax25::{Final, Modulus, Pid, Poll, Seq, SupervisoryKind};

use super::super::state::{
    Disconnect, Disconnected, Effects, ErrorCode, Indication, LinkContext, NegotiatedParams,
    RetriesRestart, TimerId, Timers, Version,
};
use super::opening_tests::{calls, station};
use super::{Event, Link};
use crate::tests::fixtures::{local, remote, remote_to_local};

const N2: u8 = 2;

fn counting(retries_restart: RetriesRestart) -> LinkContext {
    let params =
        NegotiatedParams { max_retries: N2, retries_restart, ..NegotiatedParams::v2_0_defaults() };
    LinkContext::new(local(), remote(), params, NonZeroU32::new(1200).unwrap())
}

fn hears(link: Link, ctx: &mut LinkContext, frame: Frame) -> Link {
    link.handle(ctx, Event::FrameReceived(frame)).0
}

fn sends_another(link: Link, ctx: &mut LinkContext) -> Link {
    let (link, effects) =
        link.handle(ctx, Event::DataRequest(Pid::NoLayer3, Bytes::from_static(b"line")));
    assert_eq!(effects.transmit.len(), 1);
    link
}

fn rr(acknowledges: u8, f: Final) -> Frame {
    remote_to_local::s_response(SupervisoryKind::Rr, acknowledges, f)
}

fn asked_with_one_out(ctx: &mut LinkContext) -> Link {
    let sabm = remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll);
    let link = hears(Link::Disconnected(Disconnected), ctx, sabm);
    let link = sends_another(link, ctx);
    expires(link, ctx)
}

fn expires(link: Link, ctx: &mut LinkContext) -> Link {
    let (link, effects) = link.handle(ctx, Event::T1Expired);
    assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
    assert_eq!(effects.transmit.len(), 1);
    link
}

fn gives_up(link: Link, ctx: &mut LinkContext) {
    let (link, effects) = link.handle(ctx, Event::T1Expired);
    assert!(matches!(link, Link::Disconnected(_)), "{link}");
    assert_eq!(effects.indications, [Indication::Error { code: ErrorCode::I }]);
}

fn a_new_frame_crosses_the_answer(link: Link, ctx: &mut LinkContext, acknowledges: u8) -> Link {
    let link = sends_another(link, ctx);
    let link = hears(link, ctx, rr(acknowledges, Final::Final));
    assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
    link
}

#[test]
fn a_sender_whose_new_frames_cross_every_answer_gives_up_at_n2_unless_told_otherwise() {
    let mut ctx = counting(RetriesRestart::WhenRecovered);
    let link = asked_with_one_out(&mut ctx);
    let link = a_new_frame_crosses_the_answer(link, &mut ctx, 1);
    let link = expires(link, &mut ctx);
    let link = a_new_frame_crosses_the_answer(link, &mut ctx, 2);
    assert_eq!(link.tries(), 2);
    gives_up(link, &mut ctx);
}

#[test]
fn a_sender_whose_new_frames_cross_every_answer_goes_on_past_n2_where_progress_restarts_the_count()
{
    let mut ctx = counting(RetriesRestart::OnProgress);
    let mut link = asked_with_one_out(&mut ctx);
    for acknowledges in 1..=6 {
        assert_eq!(link.tries(), 1);
        link = a_new_frame_crosses_the_answer(link, &mut ctx, acknowledges);
        assert_eq!(link.tries(), 0);
        link = expires(link, &mut ctx);
    }
    let link = hears(link, &mut ctx, rr(7, Final::Final));
    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert_eq!(link.outstanding(), 0);
}

#[test]
fn an_answer_that_acknowledges_nothing_new_leaves_the_count_where_progress_restarts_it() {
    let mut ctx = counting(RetriesRestart::OnProgress);
    let link = asked_with_one_out(&mut ctx);
    let link = a_new_frame_crosses_the_answer(link, &mut ctx, 1);
    let link = expires(link, &mut ctx);
    let link = hears(link, &mut ctx, rr(1, Final::Final));
    assert_eq!(link.tries(), 1);
    let link = expires(link, &mut ctx);
    let link = hears(link, &mut ctx, rr(1, Final::Final));
    assert_eq!(link.tries(), 2);
    gives_up(link, &mut ctx);
}

#[test]
fn a_frame_that_is_no_answer_restarts_the_count_too_where_it_acknowledges_something_new() {
    let nr = Seq::new(1, Modulus::Mod8).unwrap();
    let i = Frame::command_i(
        local(),
        remote(),
        Seq::zero(Modulus::Mod8),
        nr,
        Poll::NoPoll,
        Pid::NoLayer3,
        Bytes::from_static(b"theirs"),
    );
    for frame in [rr(1, Final::NotFinal), i] {
        for (retries_restart, tries) in
            [(RetriesRestart::WhenRecovered, 2), (RetriesRestart::OnProgress, 0)]
        {
            let mut ctx = counting(retries_restart);
            let link = asked_with_one_out(&mut ctx);
            let link = sends_another(link, &mut ctx);
            let link = expires(link, &mut ctx);
            let link = hears(link, &mut ctx, frame.clone());
            assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
            assert_eq!(link.tries(), tries, "{retries_restart:?} {frame:?}");
        }
    }
}

fn line(ns: u8) -> Frame {
    Frame::command_i(
        remote(),
        local(),
        Seq::new(ns, Modulus::Mod8).unwrap(),
        Seq::zero(Modulus::Mod8),
        Poll::NoPoll,
        Pid::NoLayer3,
        Bytes::from_static(b"line"),
    )
}

fn rnr(acknowledges: u8, f: Final) -> Frame {
    remote_to_local::s_response(SupervisoryKind::Rnr, acknowledges, f)
}

fn hanging_up(retries_restart: RetriesRestart) -> LinkContext {
    let mut ctx = counting(retries_restart);
    ctx.set_disconnect(Disconnect::Pending);
    ctx
}

fn busy_with_nothing_out(ctx: &mut LinkContext) -> Link {
    let sabm = remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll);
    let link = hears(Link::Disconnected(Disconnected), ctx, sabm);
    hears(link, ctx, rnr(0, Final::NotFinal))
}

fn gives_up_on_a_busy_peer(link: Link, ctx: &mut LinkContext) {
    let (link, effects) = link.handle(ctx, Event::T1Expired);
    assert!(matches!(link, Link::Disconnected(_)), "{link}");
    let dm = Frame::response_u(remote(), local(), Unnumbered::Dm, Final::NotFinal);
    assert_eq!(effects.transmit, [dm]);
    assert_eq!(effects.indications, [Indication::Error { code: ErrorCode::U }]);
}

#[test]
fn a_peer_that_stays_busy_is_given_up_on_after_n2_polls_while_a_disconnect_is_pending() {
    for retries_restart in [RetriesRestart::WhenRecovered, RetriesRestart::OnProgress] {
        let mut ctx = hanging_up(retries_restart);
        let mut link = busy_with_nothing_out(&mut ctx);
        for _ in 0..N2 {
            link = expires(link, &mut ctx);
            link = hears(link, &mut ctx, rnr(0, Final::Final));
            assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
        }
        gives_up_on_a_busy_peer(link, &mut ctx);
    }
}

#[test]
fn a_peer_that_stays_busy_keeps_its_link_while_no_disconnect_is_pending() {
    let mut ctx = counting(RetriesRestart::WhenRecovered);
    let mut link = busy_with_nothing_out(&mut ctx);
    for _ in 0..3 * N2 {
        link = expires(link, &mut ctx);
        link = hears(link, &mut ctx, rnr(0, Final::Final));
        assert!(matches!(link, Link::Connected(_)), "{link}");
    }
}

#[test]
fn a_busy_peer_with_a_frame_unacknowledged_keeps_its_link_while_no_disconnect_is_pending() {
    for retries_restart in [RetriesRestart::WhenRecovered, RetriesRestart::OnProgress] {
        let mut ctx = counting(retries_restart);
        let mut link = asked_with_one_out(&mut ctx);
        for _ in 0..3 * N2 {
            link = hears(link, &mut ctx, rnr(0, Final::Final));
            assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
            assert_eq!(link.tries(), 0);
            link = expires(link, &mut ctx);
            assert_eq!(link.tries(), 1);
        }
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(rr(0, Final::Final)));
        assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
        assert_eq!(effects.transmit, [line(0)]);
    }
}

#[test]
fn a_busy_peer_that_stops_answering_is_given_up_on_after_n2_polls() {
    let mut ctx = counting(RetriesRestart::WhenRecovered);
    let link = asked_with_one_out(&mut ctx);
    let mut link = hears(link, &mut ctx, rnr(0, Final::Final));
    for _ in 0..N2 {
        link = expires(link, &mut ctx);
    }
    gives_up(link, &mut ctx);
}

#[test]
fn the_frames_go_again_once_for_each_poll_however_many_answers_come() {
    let mut ctx = counting(RetriesRestart::WhenRecovered);
    let mut link = asked_with_one_out(&mut ctx);
    for _ in 1..N2 {
        let (next, effects) = link.handle(&mut ctx, Event::FrameReceived(rr(0, Final::Final)));
        assert_eq!(effects.transmit, [line(0)]);
        let (next, effects) = next.handle(&mut ctx, Event::FrameReceived(rr(0, Final::Final)));
        assert_eq!(effects, Effects::EMPTY);
        link = expires(next, &mut ctx);
    }
    let (_, effects) = link.handle(&mut ctx, Event::FrameReceived(rr(0, Final::Final)));
    assert_eq!(effects.transmit, [line(0)]);
}

#[test]
fn a_second_answer_still_acknowledges_and_ends_recovery() {
    let mut ctx = counting(RetriesRestart::WhenRecovered);
    let link = asked_with_one_out(&mut ctx);
    let link = hears(link, &mut ctx, rr(0, Final::Final));
    let link = hears(link, &mut ctx, rr(1, Final::Final));
    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert_eq!(link.outstanding(), 0);
}

#[test]
fn frames_sent_when_a_peer_is_busy_no_more_do_not_go_again_for_the_answer_to_the_poll() {
    let mut ctx = counting(RetriesRestart::WhenRecovered);
    let link = asked_with_one_out(&mut ctx);
    let link = hears(link, &mut ctx, rnr(0, Final::Final));
    let link = expires(link, &mut ctx);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(rr(0, Final::NotFinal)));
    assert_eq!(effects.transmit, [line(0)]);
    let (_, effects) = link.handle(&mut ctx, Event::FrameReceived(rr(0, Final::Final)));
    assert_eq!(effects, Effects::EMPTY);
}

#[test]
fn a_disconnect_asked_for_while_the_peer_is_polled_keeps_the_polls_already_counted() {
    let mut ctx = counting(RetriesRestart::WhenRecovered);
    let link = busy_with_nothing_out(&mut ctx);
    let link = expires(link, &mut ctx);
    ctx.set_disconnect(Disconnect::Pending);
    let link = hears(link, &mut ctx, rnr(0, Final::Final));
    let link = expires(link, &mut ctx);
    let link = hears(link, &mut ctx, rnr(0, Final::Final));
    gives_up_on_a_busy_peer(link, &mut ctx);
}

#[test]
fn a_busy_peer_that_acknowledges_something_is_polled_n2_times_more_before_a_disconnect() {
    let mut ctx = hanging_up(RetriesRestart::WhenRecovered);
    let link = asked_with_one_out(&mut ctx);
    let link = expires(link, &mut ctx);
    let mut link = hears(link, &mut ctx, rnr(1, Final::Final));
    for _ in 0..N2 {
        link = expires(link, &mut ctx);
        link = hears(link, &mut ctx, rnr(1, Final::Final));
    }
    gives_up_on_a_busy_peer(link, &mut ctx);
}

#[test]
fn a_peer_that_is_ready_again_ends_recovery_while_a_disconnect_is_pending() {
    let mut ctx = hanging_up(RetriesRestart::WhenRecovered);
    let link = busy_with_nothing_out(&mut ctx);
    let link = expires(link, &mut ctx);
    let link = hears(link, &mut ctx, rnr(0, Final::Final));
    let link = expires(link, &mut ctx);
    let link = hears(link, &mut ctx, rr(0, Final::Final));
    assert!(matches!(link, Link::Connected(_)), "{link}");
}

#[test]
fn a_peer_that_says_again_that_it_is_busy_does_not_put_off_its_poll() {
    let mut ctx = counting(RetriesRestart::WhenRecovered);
    let link = busy_with_nothing_out(&mut ctx);
    let (_link, effects) = link.handle(&mut ctx, Event::FrameReceived(rnr(0, Final::NotFinal)));
    assert_eq!(effects, Effects::EMPTY);
}

#[test]
fn a_link_tells_once_of_each_poll_it_sends() {
    let mut ctx = counting(RetriesRestart::WhenRecovered);
    assert!(!Link::Disconnected(Disconnected).take_polled());
    let mut link = asked_with_one_out(&mut ctx);
    assert_eq!([link.take_polled(), link.take_polled()], [true, false]);
    let mut link = expires(link, &mut ctx);
    assert_eq!([link.take_polled(), link.take_polled()], [true, false]);
    let mut link = hears(link, &mut ctx, rnr(1, Final::Final));
    assert!(!link.take_polled());
}

fn finds_no_route(link: Link, ctx: &mut LinkContext) -> Effects {
    let (link, effects) = link.handle(ctx, Event::NoRoute);
    assert!(matches!(link, Link::Disconnected(_)), "{link}");
    effects
}

#[test]
fn a_call_with_no_route_ends_for_want_of_one_at_the_first_frame_whatever_it_asked_with() {
    for version in [Version::Auto, Version::V22, Version::V20] {
        let mut ctx = station(version);
        let (link, asked) = calls(&mut ctx);
        assert_eq!(asked.len(), 1);
        let ended = Effects {
            timers: Timers::stop(TimerId::T1),
            indications: vec![Indication::NoRoute],
            ..Effects::EMPTY
        };
        assert_eq!(finds_no_route(link, &mut ctx), ended, "{version:?}");
    }
}

#[test]
fn a_link_that_is_up_and_has_no_route_sends_dm_and_ends_for_want_of_one() {
    let ended = Effects {
        transmit: vec![Frame::response_u(remote(), local(), Unnumbered::Dm, Final::NotFinal)],
        indications: vec![Indication::NoRoute],
        ..Effects::EMPTY
    };
    let mut ctx = counting(RetriesRestart::WhenRecovered);
    let link = asked_with_one_out(&mut ctx);
    assert_eq!(finds_no_route(link, &mut ctx), ended, "recovering");

    let mut ctx = counting(RetriesRestart::WhenRecovered);
    let sabm = remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll);
    let link = hears(Link::Disconnected(Disconnected), &mut ctx, sabm);
    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert_eq!(finds_no_route(link, &mut ctx), ended, "with nothing out");
}

#[test]
fn a_disc_with_no_route_is_not_sent_again() {
    let mut ctx = counting(RetriesRestart::WhenRecovered);
    let sabm = remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll);
    let link = hears(Link::Disconnected(Disconnected), &mut ctx, sabm);
    let (link, _) = link.handle(&mut ctx, Event::DisconnectRequest);
    assert!(matches!(link, Link::AwaitingRelease(_)), "{link}");
    let ended = Effects {
        timers: Timers::stop(TimerId::T1),
        indications: vec![Indication::NoRoute],
        ..Effects::EMPTY
    };
    assert_eq!(finds_no_route(link, &mut ctx), ended);
}
