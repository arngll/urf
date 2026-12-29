// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use urf::ax25::codec::{Frame, Unnumbered};
use urf_protocol::ax25::{Final, Modulus, Pid, Poll, Seq, SupervisoryKind};

use super::super::state::{Disconnected, Effects, LinkContext, TimerId, Timers, Version};
use super::opening_tests::{answered, calls, station, unanswered};
use super::{Event, Link};
use crate::tests::fixtures::{
    SLAVE, link_context, local, local_to_remote, mod8, remote, remote_to_local,
};

fn ui(poll: Poll) -> Frame {
    remote_to_local::u_command(Unnumbered::Ui(Pid::NoLayer3), poll)
        .with_info(Bytes::from_static(b"beacon"))
}

fn hears(link: Link, ctx: &mut LinkContext, frame: Frame) -> (Link, Effects) {
    link.handle(ctx, Event::FrameReceived(frame))
}

fn called(ctx: &mut LinkContext) -> Link {
    let sabm = remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll);
    hears(Link::Disconnected(Disconnected), ctx, sabm).0
}

fn alone(frame: Frame) -> Effects {
    Effects { transmit: vec![frame], ..Effects::EMPTY }
}

fn dm() -> Frame {
    Frame::response_u(remote(), local(), Unnumbered::Dm, Final::Final)
}

fn rr(nr: u8) -> Frame {
    local_to_remote::s_response(SupervisoryKind::Rr, nr, Final::Final)
}

fn a_ui_frame_draws(link: Link, ctx: &mut LinkContext, state: &str, answer: Frame) -> Link {
    assert_eq!(link.to_string(), state);
    let (link, effects) = hears(link, ctx, ui(Poll::NoPoll));
    assert_eq!((link.to_string().as_str(), effects), (state, Effects::EMPTY));
    let (link, effects) = hears(link, ctx, ui(Poll::Poll));
    assert_eq!((link.to_string().as_str(), effects), (state, alone(answer)));
    link
}

#[test]
fn a_polled_ui_frame_with_no_link_draws_dm() {
    let mut ctx = link_context();
    a_ui_frame_draws(Link::Disconnected(Disconnected), &mut ctx, "Disconnected", dm());
}

#[test]
fn a_polled_ui_frame_after_a_call_given_up_draws_dm_and_the_lifetime_is_waited_out() {
    let lifetime = Duration::from_millis(450);
    let mut ctx = link_context().with_version(Version::V20).with_frame_lifetime(lifetime);
    let (link, _) = calls(&mut ctx);
    let (link, _) = answered(&mut ctx, link, Unnumbered::Dm);
    a_ui_frame_draws(link, &mut ctx, "Settling", dm());
}

#[test]
fn a_polled_ui_frame_after_the_peers_xid_draws_dm_and_the_sabm_is_still_awaited() {
    let mut ctx = link_context();
    let xid = remote_to_local::u_command(Unnumbered::Xid, Poll::Poll);
    let (link, _) = hears(Link::Disconnected(Disconnected), &mut ctx, xid);
    a_ui_frame_draws(link, &mut ctx, "XidAnswered", dm());
}

#[test]
fn a_polled_ui_frame_while_our_xid_is_out_draws_dm() {
    let mut ctx = station(Version::Auto);
    let (link, _) = calls(&mut ctx);
    a_ui_frame_draws(link, &mut ctx, "XidSent", dm());
}

#[test]
fn a_polled_ui_frame_while_our_sabm_is_out_draws_dm() {
    let mut ctx = station(Version::V20);
    let (link, _) = calls(&mut ctx);
    a_ui_frame_draws(link, &mut ctx, "SabmSent", dm());
}

#[test]
fn a_polled_ui_frame_while_our_sabme_is_out_draws_dm() {
    let mut ctx = station(Version::V20Plus);
    let (link, _) = calls(&mut ctx);
    a_ui_frame_draws(link, &mut ctx, "SabmeSent", dm());
}

#[test]
fn a_polled_ui_frame_while_our_tentative_sabme_is_out_draws_dm() {
    let mut ctx = station(Version::Auto);
    let (link, _) = calls(&mut ctx);
    let (link, _, _) = unanswered(&mut ctx, link, 2);
    a_ui_frame_draws(link, &mut ctx, "SabmeTried", dm());
}

#[test]
fn a_polled_ui_frame_while_a_refused_sabme_waits_out_t1_draws_dm() {
    let mut ctx = station(Version::Auto);
    let (link, _) = calls(&mut ctx);
    let (link, _, _) = unanswered(&mut ctx, link, 2);
    let (link, _) = answered(&mut ctx, link, Unnumbered::Dm);
    a_ui_frame_draws(link, &mut ctx, "SabmeRefused", dm());
}

#[test]
fn a_polled_ui_frame_while_our_disc_is_out_draws_dm() {
    let mut ctx = link_context();
    let (link, _) = called(&mut ctx).handle(&mut ctx, Event::DisconnectRequest);
    a_ui_frame_draws(link, &mut ctx, "AwaitingRelease", dm());
}

#[test]
fn a_polled_ui_frame_on_a_link_that_is_up_draws_rr_with_f() {
    let mut ctx = link_context();
    let link = called(&mut ctx);
    a_ui_frame_draws(link, &mut ctx, "Connected", rr(0));
}

#[test]
fn a_polled_ui_frame_on_a_recovering_link_draws_rr_with_f_and_recovery_goes_on() {
    let mut ctx = link_context();
    let (link, _) = called(&mut ctx).handle(&mut ctx, Event::T1Expired);
    a_ui_frame_draws(link, &mut ctx, "TimerRecovery", rr(0));
}

#[test]
fn a_polled_ui_frame_while_an_xid_is_out_on_the_link_draws_rr_with_f() {
    let mut ctx = station(Version::V22Minus);
    let (link, _) = calls(&mut ctx);
    let (link, _) = answered(&mut ctx, link, Unnumbered::Ua);
    let nr = Seq::zero(Modulus::Mod128);
    let rr = Frame::response_s(remote(), local(), SupervisoryKind::Rr, nr, Final::Final);
    a_ui_frame_draws(link, &mut ctx, "Negotiating", rr);
}

#[test]
fn the_rr_a_polled_ui_frame_draws_is_the_acknowledgment_that_was_owed() {
    let mut ctx = link_context();
    let link = called(&mut ctx);
    let (link, _) = hears(link, &mut ctx, remote_to_local::i_command(0, 0, b"text"));
    let link = a_ui_frame_draws(link, &mut ctx, "Connected", rr(1));
    let (_, effects) = link.handle(&mut ctx, Event::T2Expired);
    assert_eq!(effects.transmit, []);
}

#[test]
fn a_polled_ui_frame_to_a_busy_station_draws_rnr_with_f() {
    let mut ctx = link_context();
    let link = (0..5).fold(called(&mut ctx), |link, ns| {
        hears(link, &mut ctx, remote_to_local::i_command(ns, 0, b"text")).0
    });
    let rnr = local_to_remote::s_response(SupervisoryKind::Rnr, 4, Final::Final);
    a_ui_frame_draws(link, &mut ctx, "Connected", rnr);
}

#[test]
fn a_polled_ui_frame_draws_rr_and_no_reject_while_an_i_frame_is_missing() {
    let mut ctx = link_context();
    let link = called(&mut ctx);
    let (link, _) = hears(link, &mut ctx, remote_to_local::i_command(1, 0, b"text"));
    a_ui_frame_draws(link, &mut ctx, "Connected", rr(0));
}

fn under_master(ctx: &mut LinkContext) -> Link {
    let sabm = remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll).as_dama_master();
    let (link, _) = hears(Link::Disconnected(Disconnected), ctx, sabm);
    link.take_turn(ctx).0
}

fn writes(link: Link, ctx: &mut LinkContext) -> Link {
    let line = Event::DataRequest(Pid::NoLayer3, Bytes::from_static(b"line"));
    let (link, effects) = link.handle(ctx, line);
    assert_eq!(effects.transmit, []);
    link
}

fn our_i() -> Frame {
    let line = Bytes::from_static(b"line");
    Frame::command_i(remote(), local(), mod8(0), mod8(0), Poll::NoPoll, Pid::NoLayer3, line)
}

#[test]
fn a_masters_polled_ui_frame_is_a_turn_which_its_answer_begins() {
    let mut ctx = link_context().with_dama_slave(SLAVE);
    let link = under_master(&mut ctx);
    let link = writes(link, &mut ctx);
    let (link, effects) = hears(link, &mut ctx, ui(Poll::Poll).as_dama_master());
    assert_eq!(effects.transmit, []);
    let (link, effects) = link.take_turn(&mut ctx);
    assert_eq!(link.to_string(), "Connected");
    assert_eq!(effects.transmit, [rr(0), our_i()]);
}

#[test]
fn the_answer_to_a_polled_ui_frame_that_is_no_masters_waits_for_the_turn() {
    let mut ctx = link_context().with_dama_slave(SLAVE);
    let link = under_master(&mut ctx);
    let (link, effects) = hears(link, &mut ctx, ui(Poll::Poll));
    assert_eq!(effects, Effects::EMPTY);
    let (_, effects) = link.take_turn(&mut ctx);
    let t3 = Timers::start(TimerId::T3, ctx.params.idle_timeout);
    assert_eq!(effects, Effects { timers: t3, ..alone(rr(0)) });
}
