// SPDX-License-Identifier: ISC

use std::num::NonZeroU32;

use bytes::Bytes;
use urf::ax25::codec::{Frame, Unnumbered};
use urf_protocol::ax25::{Final, Modulus, Pid, Poll, Seq, SupervisoryKind};

use super::super::state::{Disconnected, LinkContext, NegotiatedParams};
use super::{Event, Link};
use crate::paclen::Tally;
use crate::tests::fixtures::{SLAVE, local, remote, remote_to_local};

const LINE: &[u8] = b"ten octets";

fn station() -> LinkContext {
    LinkContext::new(
        local(),
        remote(),
        NegotiatedParams::defaults_at(Modulus::Mod128),
        NonZeroU32::new(1200).unwrap(),
    )
}

fn sends(link: Link, ctx: &mut LinkContext, frames: u8) -> Link {
    (0..frames).fold(link, |link, _| {
        link.handle(ctx, Event::DataRequest(Pid::NoLayer3, Bytes::from_static(LINE))).0
    })
}

fn with_out(ctx: &mut LinkContext, frames: u8) -> Link {
    let sabme = remote_to_local::u_command(Unnumbered::Sabme, Poll::Poll);
    let (link, _) = Link::Disconnected(Disconnected).handle(ctx, Event::FrameReceived(sabme));
    let mut link = sends(link, ctx, frames);
    link.take_tally();
    link
}

fn enquires(link: Link, ctx: &mut LinkContext) -> Link {
    let (link, _) = link.handle(ctx, Event::T1Expired);
    assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
    link
}

fn peer_says(kind: SupervisoryKind, nr: u8, f: Final) -> Frame {
    Frame::response_s(local(), remote(), kind, Seq::new(nr, Modulus::Mod128).unwrap(), f)
}

fn hears(link: Link, ctx: &mut LinkContext, frame: Frame) -> Link {
    link.handle(ctx, Event::FrameReceived(frame)).0
}

fn tally(frames: usize, lost: usize) -> Tally {
    Tally { frames, data: 10 * frames, lost }
}

#[test]
fn a_link_that_is_not_up_has_sent_and_lost_nothing() {
    assert_eq!(Link::Disconnected(Disconnected).take_tally(), tally(0, 0));
}

#[test]
fn a_link_tells_once_of_the_i_frames_it_sent_and_what_they_carried() {
    let mut ctx = station();
    let link = with_out(&mut ctx, 0);
    let mut link = sends(link, &mut ctx, 3);
    assert_eq!([link.take_tally(), link.take_tally()], [tally(3, 0), tally(0, 0)]);
}

#[test]
fn a_rej_reports_one_frame_lost_and_not_those_sent_again_behind_it() {
    let mut ctx = station();
    let link = with_out(&mut ctx, 4);
    let mut link = hears(link, &mut ctx, peer_says(SupervisoryKind::Rej, 1, Final::NotFinal));
    assert_eq!(link.take_tally(), tally(3, 1));
}

#[test]
fn a_rej_that_leaves_nothing_unacknowledged_reports_nothing_lost() {
    let mut ctx = station();
    let link = with_out(&mut ctx, 4);
    let mut link = hears(link, &mut ctx, peer_says(SupervisoryKind::Rej, 4, Final::NotFinal));
    assert_eq!(link.take_tally(), tally(0, 0));
}

#[test]
fn an_srej_reports_the_frame_it_names_lost() {
    let mut ctx = station();
    let link = with_out(&mut ctx, 4);
    let mut link = hears(link, &mut ctx, peer_says(SupervisoryKind::Srej, 1, Final::NotFinal));
    assert_eq!(link.take_tally(), tally(1, 1));
}

#[test]
fn an_srej_that_lists_frames_reports_each_of_them_lost() {
    let mut ctx = station();
    let link = with_out(&mut ctx, 5);
    let srej = peer_says(SupervisoryKind::Srej, 1, Final::NotFinal)
        .with_info(Bytes::from_static(&[0x06, 0x08]));
    let mut link = hears(link, &mut ctx, srej);
    assert_eq!(link.take_tally(), tally(3, 3));
}

#[test]
fn a_poll_answered_with_a_frame_missing_reports_that_frame_lost_and_not_those_behind_it() {
    for kind in [SupervisoryKind::Rr, SupervisoryKind::Rej] {
        let mut ctx = station();
        let link = with_out(&mut ctx, 4);
        let link = enquires(link, &mut ctx);
        let mut link = hears(link, &mut ctx, peer_says(kind, 1, Final::Final));
        assert_eq!(link.take_tally(), tally(3, 1), "{kind:?}");
    }
}

#[test]
fn a_poll_answered_with_an_srej_reports_the_frame_it_names_lost() {
    let mut ctx = station();
    let link = with_out(&mut ctx, 4);
    let link = enquires(link, &mut ctx);
    let mut link = hears(link, &mut ctx, peer_says(SupervisoryKind::Srej, 1, Final::Final));
    assert_eq!(link.take_tally(), tally(1, 1));
}

#[test]
fn a_poll_answered_with_everything_acknowledged_reports_nothing_lost() {
    let mut ctx = station();
    let link = with_out(&mut ctx, 4);
    let link = enquires(link, &mut ctx);
    let mut link = hears(link, &mut ctx, peer_says(SupervisoryKind::Rr, 4, Final::Final));
    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert_eq!(link.take_tally(), tally(0, 0));
}

#[test]
fn a_frame_first_sent_after_the_poll_is_not_shown_lost_by_its_answer() {
    let mut ctx = station();
    let link = with_out(&mut ctx, 1);
    let link = enquires(link, &mut ctx);
    let mut link = sends(link, &mut ctx, 1);
    assert_eq!(link.take_tally(), tally(1, 0));
    let mut link = hears(link, &mut ctx, peer_says(SupervisoryKind::Rr, 1, Final::Final));
    assert_eq!(link.take_tally(), tally(1, 0));
}

#[test]
fn a_loss_that_a_rej_and_then_the_answer_to_a_poll_both_show_is_one_loss() {
    let mut ctx = station();
    let link = with_out(&mut ctx, 4);
    let link = enquires(link, &mut ctx);
    let mut link = hears(link, &mut ctx, peer_says(SupervisoryKind::Rej, 1, Final::NotFinal));
    assert_eq!(link.take_tally(), tally(3, 1));
    let mut link = hears(link, &mut ctx, peer_says(SupervisoryKind::Rr, 1, Final::Final));
    assert_eq!(link.take_tally(), tally(3, 0));
}

#[test]
fn a_loss_that_an_srej_and_then_the_answer_to_a_poll_both_show_is_one_loss() {
    let mut ctx = station();
    let link = with_out(&mut ctx, 4);
    let link = enquires(link, &mut ctx);
    let mut link = hears(link, &mut ctx, peer_says(SupervisoryKind::Srej, 1, Final::NotFinal));
    assert_eq!(link.take_tally(), tally(1, 1));
    let mut link = hears(link, &mut ctx, peer_says(SupervisoryKind::Rr, 1, Final::Final));
    assert_eq!(link.take_tally(), tally(3, 0));
}

#[test]
fn a_frame_that_each_of_two_polls_shows_missing_was_lost_twice() {
    let mut ctx = station();
    let mut link = with_out(&mut ctx, 1);
    for _ in 0..2 {
        link = enquires(link, &mut ctx);
        link = hears(link, &mut ctx, peer_says(SupervisoryKind::Rr, 0, Final::Final));
        assert_eq!(link.take_tally(), tally(1, 1));
    }
}

#[test]
fn what_a_busy_peer_has_not_taken_is_not_lost() {
    let mut ctx = station();
    let link = with_out(&mut ctx, 4);
    let link = enquires(link, &mut ctx);
    let mut link = hears(link, &mut ctx, peer_says(SupervisoryKind::Rnr, 1, Final::Final));
    assert_eq!(link.take_tally(), tally(0, 0));
    let mut link = hears(link, &mut ctx, peer_says(SupervisoryKind::Rr, 1, Final::NotFinal));
    assert_eq!(link.take_tally(), tally(3, 0));
}

#[test]
fn what_a_peer_did_not_take_while_busy_is_not_lost_when_a_later_poll_finds_it_ready() {
    let mut ctx = station();
    let link = with_out(&mut ctx, 4);
    let link = hears(link, &mut ctx, peer_says(SupervisoryKind::Rnr, 1, Final::NotFinal));
    let link = enquires(link, &mut ctx);
    let mut link = hears(link, &mut ctx, peer_says(SupervisoryKind::Rr, 1, Final::Final));
    assert_eq!(link.take_tally(), tally(3, 0));
}

#[test]
fn what_a_dama_slave_sends_again_in_its_next_turn_is_not_lost_until_a_rej_says_so() {
    let mut ctx = station().with_dama_slave(SLAVE);
    let sabme = remote_to_local::u_command(Unnumbered::Sabme, Poll::Poll).as_dama_master();
    let link = hears(Link::Disconnected(Disconnected), &mut ctx, sabme);
    let (link, _) = link.take_turn(&mut ctx);
    let link = sends(link, &mut ctx, 2);
    let (mut link, _) = link.take_turn(&mut ctx);
    assert_eq!(link.take_tally(), tally(2, 0));
    let (mut link, _) = link.take_turn(&mut ctx);
    assert_eq!(link.take_tally(), tally(2, 0));
    let rej = peer_says(SupervisoryKind::Rej, 0, Final::NotFinal).as_dama_master();
    let link = hears(link, &mut ctx, rej);
    let (mut link, _) = link.take_turn(&mut ctx);
    assert_eq!(link.take_tally(), tally(2, 1));
}
