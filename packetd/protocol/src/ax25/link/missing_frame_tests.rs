// SPDX-License-Identifier: ISC

use std::num::{NonZeroU8, NonZeroU32};

use bytes::Bytes;
use urf::ax25::codec::{Frame, Unnumbered};
use urf_protocol::ax25::{Final, Pid, Poll, SupervisoryKind};

use super::super::state::{Disconnected, Effects, Indication, LinkContext, NegotiatedParams};
use super::{Event, Link};
use crate::tests::fixtures::{local, mod8, remote, remote_to_local};

fn limited_to(polls: Option<u8>) -> LinkContext {
    let params = NegotiatedParams {
        missing_frame_limit: polls.and_then(NonZeroU8::new),
        ..NegotiatedParams::v2_0_defaults()
    };
    LinkContext::new(local(), remote(), params, NonZeroU32::new(1200).unwrap())
}

fn called_by_the_peer(ctx: &mut LinkContext) -> Link {
    let sabm = remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll);
    Link::Disconnected(Disconnected).handle(ctx, Event::FrameReceived(sabm)).0
}

fn i_frame(ns: u8, poll: Poll) -> Frame {
    let data = Bytes::from_static(b"line");
    Frame::command_i(local(), remote(), mod8(ns), mod8(0), poll, Pid::NoLayer3, data)
}

fn polls_past_frame_0(link: Link, ctx: &mut LinkContext) -> (Link, Effects) {
    link.handle(ctx, Event::FrameReceived(i_frame(1, Poll::Poll)))
}

fn answer(kind: SupervisoryKind, vr: u8) -> Frame {
    Frame::response_s(remote(), local(), kind, mod8(vr), Final::Final)
}

#[test]
fn a_peer_that_polls_past_a_frame_that_never_comes_is_answered_for_ever_where_no_limit_is_set() {
    let mut ctx = limited_to(None);
    let (mut link, effects) = {
        let link = called_by_the_peer(&mut ctx);
        polls_past_frame_0(link, &mut ctx)
    };
    assert_eq!(effects.transmit, [answer(SupervisoryKind::Rej, 0)]);
    for _ in 0..1000 {
        let (next, effects) = polls_past_frame_0(link, &mut ctx);
        assert_eq!(effects.transmit, [answer(SupervisoryKind::Rr, 0)]);
        link = next;
    }
}

#[test]
fn a_link_is_given_up_with_dm_at_the_last_poll_its_limit_allows_with_a_frame_still_missing() {
    let mut ctx = limited_to(Some(3));
    let link = called_by_the_peer(&mut ctx);
    let (link, _) = polls_past_frame_0(link, &mut ctx);
    let enquiry = remote_to_local::s_command(SupervisoryKind::Rr, 0, Poll::Poll);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(enquiry));
    assert_eq!(effects.transmit, [answer(SupervisoryKind::Rr, 0)]);

    let (link, effects) = polls_past_frame_0(link, &mut ctx);
    assert!(matches!(link, Link::Disconnected(_)), "{link}");
    let dm = Frame::response_u(remote(), local(), Unnumbered::Dm, Final::Final);
    assert_eq!(effects.transmit, [dm]);
    assert_eq!(effects.indications, [Indication::MissingFrame { ns: mod8(0), polls: 3 }]);
}

#[test]
fn the_frame_that_was_missing_starts_the_count_over_when_it_comes() {
    let mut ctx = limited_to(Some(2));
    let link = called_by_the_peer(&mut ctx);
    let (link, _) = polls_past_frame_0(link, &mut ctx);
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(i_frame(0, Poll::NoPoll)));
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(i_frame(3, Poll::Poll)));
    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert_eq!(effects.transmit, [answer(SupervisoryKind::Rej, 2)]);
}

#[test]
fn polls_with_no_frame_missing_do_not_count() {
    let mut ctx = limited_to(Some(1));
    let mut link = called_by_the_peer(&mut ctx);
    for _ in 0..10 {
        let enquiry = remote_to_local::s_command(SupervisoryKind::Rr, 0, Poll::Poll);
        let (next, effects) = link.handle(&mut ctx, Event::FrameReceived(enquiry));
        assert_eq!(effects.transmit, [answer(SupervisoryKind::Rr, 0)]);
        link = next;
    }
}
