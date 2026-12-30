// SPDX-License-Identifier: ISC

use bytes::Bytes;
use urf::ax25::codec::{Frame, Unnumbered};
use urf_protocol::ax25::{Final, Modulus, Poll, UnnumberedKind};

use super::super::state::{
    Effects, ErrorCode, Indication, Lesson, LinkContext, NegotiatedParams, Opening, Version,
};
use super::negotiating_tests::{EVERY_REJECT_AT_128, REJ_AT_8, SREJ_LISTS_AT_128, hears, response};
use super::opening_tests::{answered, calls, commands, station, unanswered};
use super::{Disconnected, Event, Link};
use crate::tests::fixtures::{SLAVE, remote_to_local};

fn remembered(opening: Opening) -> LinkContext {
    station(Version::Auto).with_remembered(Some(opening))
}

fn answers_the_xid(ctx: &mut LinkContext, link: Link) -> (Link, Effects) {
    hears(link, ctx, response(SREJ_LISTS_AT_128, 7, Final::Final))
}

fn up_by_the_tentative_sabme(ctx: &mut LinkContext) -> Link {
    let (link, _) = calls(ctx);
    let (link, asked, _) = unanswered(ctx, link, 2);
    assert_eq!(asked, [UnnumberedKind::Xid, UnnumberedKind::Sabme]);
    let (link, up) = answered(ctx, link, Unnumbered::Ua);
    assert_eq!((link.to_string().as_str(), up.lesson), ("Negotiating", None));
    link
}

fn sends(ctx: &mut LinkContext, link: Link, command: Unnumbered) -> (Link, Option<Lesson>) {
    let (link, effects) = hears(link, ctx, remote_to_local::u_command(command, Poll::Poll));
    (link, effects.lesson)
}

fn xid_command() -> Frame {
    remote_to_local::u_command(Unnumbered::Xid, Poll::Poll)
        .with_info(response(EVERY_REJECT_AT_128, 7, Final::Final).info().clone())
}

#[test]
fn an_xid_answered_before_the_link_teaches_v22_when_the_link_is_up() {
    for (functions, asks) in
        [(EVERY_REJECT_AT_128, UnnumberedKind::Sabme), (REJ_AT_8, UnnumberedKind::Sabm)]
    {
        let mut ctx = station(Version::Auto);
        let (link, _) = calls(&mut ctx);
        let (link, effects) = hears(link, &mut ctx, response(functions, 7, Final::Final));
        assert_eq!((commands(&effects), effects.lesson), (vec![asks], None));
        let (_, up) = answered(&mut ctx, link, Unnumbered::Ua);
        assert_eq!(up.lesson, Some(Lesson::Negotiated(Opening::V22)));
    }
}

#[test]
fn an_xid_answered_on_the_link_teaches_v22_minus() {
    let mut ctx = station(Version::Auto);
    let link = up_by_the_tentative_sabme(&mut ctx);
    let (_, effects) = answers_the_xid(&mut ctx, link);
    assert_eq!(effects.lesson, Some(Lesson::Negotiated(Opening::V22Minus)));
}

#[test]
fn an_xid_unanswered_on_the_link_teaches_v20_plus() {
    let mut ctx = station(Version::Auto);
    let link = up_by_the_tentative_sabme(&mut ctx);
    let (link, _, once) = unanswered(&mut ctx, link, 1);
    assert_eq!(once.lesson, None);
    let (_, _, twice) = unanswered(&mut ctx, link, 1);
    assert_eq!(twice.lesson, Some(Lesson::Negotiated(Opening::V20Plus)));
}

#[test]
fn an_xid_refused_on_the_link_teaches_v20_plus_and_the_link_asked_for_again_teaches_nothing() {
    let mut ctx = station(Version::Auto);
    let link = up_by_the_tentative_sabme(&mut ctx);
    let (link, effects) = answered(&mut ctx, link, Unnumbered::Frmr);
    assert_eq!(effects.lesson, Some(Lesson::Negotiated(Opening::V20Plus)));
    assert_eq!(effects.indications, [Indication::Error { code: ErrorCode::K }]);
    let (link, released) = answered(&mut ctx, link, Unnumbered::Ua);
    assert_eq!((link.to_string().as_str(), released.lesson), ("SabmeSent", None));
    let (link, up) = answered(&mut ctx, link, Unnumbered::Ua);
    assert_eq!((link.to_string().as_str(), up.lesson), ("Connected", None));
}

#[test]
fn a_link_the_peer_ends_while_our_xid_is_out_teaches_nothing() {
    let mut ctx = station(Version::Auto);
    let link = up_by_the_tentative_sabme(&mut ctx);
    let (link, effects) = answered(&mut ctx, link, Unnumbered::Dm);
    assert_eq!((link.to_string().as_str(), effects.lesson), ("Disconnected", None));
}

#[test]
fn a_sabme_refused_teaches_v20_once_the_sabm_is_answered() {
    let mut ctx = station(Version::Auto);
    let (link, _) = calls(&mut ctx);
    let (link, _, _) = unanswered(&mut ctx, link, 2);
    let (link, refused) = answered(&mut ctx, link, Unnumbered::Dm);
    let (link, asked, waited) = unanswered(&mut ctx, link, 1);
    assert_eq!(asked, [UnnumberedKind::Sabm]);
    assert_eq!((refused.lesson, waited.lesson), (None, None));
    let (_, up) = answered(&mut ctx, link, Unnumbered::Ua);
    assert_eq!(up.lesson, Some(Lesson::Negotiated(Opening::V20)));
}

#[test]
fn a_sabme_ignored_teaches_v20_once_the_sabm_is_answered() {
    let mut ctx = station(Version::Auto);
    let (link, _) = calls(&mut ctx);
    let (link, _, _) = unanswered(&mut ctx, link, 12);
    assert_eq!(link.to_string(), "SabmSent");
    let (_, up) = answered(&mut ctx, link, Unnumbered::Ua);
    assert_eq!(up.lesson, Some(Lesson::Negotiated(Opening::V20)));
}

#[test]
fn a_station_that_refuses_both_xids_teaches_v20_once_the_sabm_is_answered() {
    let mut ctx = station(Version::Auto);
    let (link, _) = calls(&mut ctx);
    let (link, _) = answered(&mut ctx, link, Unnumbered::Frmr);
    let (link, _) = answered(&mut ctx, link, Unnumbered::Frmr);
    assert_eq!(link.to_string(), "SabmSent");
    let (_, up) = answered(&mut ctx, link, Unnumbered::Ua);
    assert_eq!(up.lesson, Some(Lesson::Negotiated(Opening::V20)));
}

#[test]
fn a_call_that_nothing_answers_teaches_nothing() {
    let mut ctx = station(Version::Auto);
    let (link, _) = calls(&mut ctx);
    let (link, _, last) = unanswered(&mut ctx, link, 22);
    assert_eq!((link.to_string().as_str(), last.lesson), ("Disconnected", None));
}

#[test]
fn a_link_to_a_station_whose_version_is_named_teaches_nothing() {
    for version in [Version::V20, Version::V20Plus, Version::V22] {
        let mut ctx = station(version);
        let (link, _) = calls(&mut ctx);
        let link = if version == Version::V22 { answers_the_xid(&mut ctx, link).0 } else { link };
        let (link, up) = answered(&mut ctx, link, Unnumbered::Ua);
        assert_eq!((link.to_string().as_str(), up.lesson), ("Connected", None), "{version:?}");
    }
    let mut ctx = station(Version::V22Minus);
    let (link, _) = calls(&mut ctx);
    let (link, _) = answered(&mut ctx, link, Unnumbered::Ua);
    let (link, over) = answers_the_xid(&mut ctx, link);
    assert_eq!((link.to_string().as_str(), over.lesson), ("Connected", None));
}

#[test]
fn a_station_remembered_as_v20_is_called_with_a_sabm_alone() {
    let mut ctx = remembered(Opening::V20);
    let (link, asked) = calls(&mut ctx);
    assert_eq!((link.to_string().as_str(), asked), ("SabmSent", vec![UnnumberedKind::Sabm]));
    assert_eq!(ctx.params, NegotiatedParams::v2_0_defaults());
    let (link, up) = answered(&mut ctx, link, Unnumbered::Ua);
    assert_eq!((link.to_string().as_str(), up.transmit), ("Connected", vec![]));
    assert_eq!(up.lesson, None);
}

#[test]
fn a_station_remembered_as_v20_plus_is_called_with_a_sabme_and_asked_no_xid() {
    let mut ctx = remembered(Opening::V20Plus);
    let (link, asked) = calls(&mut ctx);
    assert_eq!((link.to_string().as_str(), asked), ("SabmeTried", vec![UnnumberedKind::Sabme]));
    assert_eq!(ctx.params, NegotiatedParams::defaults_at(Modulus::Mod128));
    let (link, up) = answered(&mut ctx, link, Unnumbered::Ua);
    assert_eq!((link.to_string().as_str(), up.transmit), ("Connected", vec![]));
    assert_eq!(up.lesson, None);
}

#[test]
fn a_station_remembered_as_v22_minus_is_called_with_a_sabme_and_asked_its_xid_on_the_link() {
    let mut ctx = remembered(Opening::V22Minus);
    let (link, asked) = calls(&mut ctx);
    assert_eq!((link.to_string().as_str(), asked), ("SabmeTried", vec![UnnumberedKind::Sabme]));
    let (link, up) = answered(&mut ctx, link, Unnumbered::Ua);
    assert_eq!(link.to_string(), "Negotiating");
    assert_eq!(commands(&up), [UnnumberedKind::Xid]);
    let (link, over) = answers_the_xid(&mut ctx, link);
    assert_eq!((link.to_string().as_str(), over.lesson), ("Connected", None));
}

#[test]
fn a_station_remembered_as_v22_is_asked_its_xid_first() {
    let mut ctx = remembered(Opening::V22);
    let (link, asked) = calls(&mut ctx);
    assert_eq!(asked, [UnnumberedKind::Xid]);
    let (link, _) = answers_the_xid(&mut ctx, link);
    let (link, up) = answered(&mut ctx, link, Unnumbered::Ua);
    assert_eq!((link.to_string().as_str(), up.lesson), ("Connected", None));
}

#[test]
fn a_station_remembered_as_v22_minus_that_leaves_the_xid_unanswered_is_corrected_to_v20_plus() {
    let mut ctx = remembered(Opening::V22Minus);
    let (link, _) = calls(&mut ctx);
    let (link, _) = answered(&mut ctx, link, Unnumbered::Ua);
    let (link, _, over) = unanswered(&mut ctx, link, 2);
    assert_eq!(link.to_string(), "Connected");
    assert_eq!(over.lesson, Some(Lesson::Corrected(Opening::V20Plus)));
}

#[test]
fn a_station_remembered_as_taking_a_sabme_that_refuses_it_is_corrected_to_v20() {
    for opening in [Opening::V20Plus, Opening::V22Minus] {
        for refusal in [Unnumbered::Dm, Unnumbered::Frmr] {
            let mut ctx = remembered(opening);
            let (link, _) = calls(&mut ctx);
            let (link, _) = answered(&mut ctx, link, refusal);
            assert_eq!(link.to_string(), "SabmeRefused");
            let (link, asked, _) = unanswered(&mut ctx, link, 1);
            assert_eq!(asked, [UnnumberedKind::Sabm]);
            let (_, up) = answered(&mut ctx, link, Unnumbered::Ua);
            assert_eq!(up.lesson, Some(Lesson::Corrected(Opening::V20)), "{opening:?}");
        }
    }
}

#[test]
fn a_station_remembered_as_v22_that_answers_no_xid_first_falls_back_as_under_auto() {
    let mut ctx = remembered(Opening::V22);
    let link = up_by_the_tentative_sabme(&mut ctx);
    let (_, over) = answers_the_xid(&mut ctx, link);
    assert_eq!(over.lesson, Some(Lesson::Corrected(Opening::V22Minus)));
}

#[test]
fn a_station_that_sends_an_xid_with_no_link_up_teaches_v22_and_its_sabm_or_sabme_nothing_more() {
    for command in [Unnumbered::Sabm, Unnumbered::Sabme] {
        let mut ctx = station(Version::Auto);
        let (link, asked) = hears(Link::Disconnected(Disconnected), &mut ctx, xid_command());
        assert_eq!(asked.lesson, Some(Lesson::Called(Opening::V22)));
        let (link, up) = sends(&mut ctx, link, command);
        assert_eq!((link.to_string().as_str(), up), ("Connected", None));
    }
}

#[test]
fn a_station_that_sends_a_sabme_with_no_xid_before_it_teaches_v22_minus() {
    let mut ctx = station(Version::Auto);
    let (_, lesson) = sends(&mut ctx, Link::Disconnected(Disconnected), Unnumbered::Sabme);
    assert_eq!(lesson, Some(Lesson::Called(Opening::V22Minus)));
}

#[test]
fn a_station_that_sends_a_sabm_teaches_nothing() {
    let mut ctx = station(Version::Auto);
    let (link, lesson) = sends(&mut ctx, Link::Disconnected(Disconnected), Unnumbered::Sabm);
    assert_eq!((link.to_string().as_str(), lesson), ("Connected", None));
}

#[test]
fn a_call_from_a_station_whose_version_is_named_teaches_nothing() {
    for version in [Version::V20Plus, Version::V22Minus, Version::V22] {
        let mut ctx = station(version);
        let (_, lesson) = sends(&mut ctx, Link::Disconnected(Disconnected), Unnumbered::Sabme);
        assert_eq!(lesson, None, "{version:?}");
        let (_, asked) = hears(Link::Disconnected(Disconnected), &mut ctx, xid_command());
        assert_eq!(asked.lesson, None, "{version:?}");
    }
}

#[test]
fn a_station_that_calls_while_our_xid_is_out_teaches_as_one_that_calls_with_no_link() {
    for (command, lesson) in
        [(Unnumbered::Sabm, None), (Unnumbered::Sabme, Some(Lesson::Called(Opening::V22Minus)))]
    {
        let mut ctx = station(Version::Auto);
        let (link, _) = calls(&mut ctx);
        let (link, taught) = sends(&mut ctx, link, command);
        assert_eq!((link.to_string().as_str(), taught), ("Connected", lesson));
    }
    for command in [Unnumbered::Sabm, Unnumbered::Sabme] {
        let mut ctx = station(Version::Auto);
        let (link, _) = calls(&mut ctx);
        let (link, crossed) = hears(link, &mut ctx, xid_command());
        assert_eq!(crossed.lesson, Some(Lesson::Called(Opening::V22)));
        let (link, taught) = sends(&mut ctx, link, command);
        assert_eq!((link.to_string().as_str(), taught), ("Connected", None));
    }
}

#[test]
fn a_link_that_a_dama_master_keeps_from_asking_its_xid_teaches_nothing() {
    let mut ctx = station(Version::Auto).with_dama_slave(SLAVE);
    let link = up_by_the_tentative_sabme(&mut ctx);
    let ua = remote_to_local::u_response(Unnumbered::Ua, Final::Final).as_dama_master();
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(ua));
    assert_eq!((link.to_string().as_str(), effects.lesson), ("Connected", None));
}

#[test]
fn an_xid_that_cannot_be_read_teaches_as_any_other_does() {
    let unreadable =
        remote_to_local::u_command(Unnumbered::Xid, Poll::Poll).with_info(Bytes::from_static(&[0]));
    let mut ctx = station(Version::Auto);
    let (_, effects) = hears(Link::Disconnected(Disconnected), &mut ctx, unreadable);
    assert_eq!(effects.lesson, Some(Lesson::Called(Opening::V22)));
}
