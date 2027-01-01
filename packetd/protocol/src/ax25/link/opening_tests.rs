// SPDX-License-Identifier: ISC

use std::num::{NonZeroU8, NonZeroU32};
use std::time::Duration;

use urf::ax25::codec::Unnumbered;
use urf_protocol::ax25::{ControlField, Final, Modulus, Poll, PollFinal, UnnumberedKind};

use super::super::state::{
    Disconnected, Effects, ErrorCode, Indication, LinkContext, NegotiatedParams, TimerId, Timers,
    Version,
};
use super::{Event, Link};
use crate::tests::fixtures::{local, remote, remote_to_local};

pub(super) fn station(version: Version) -> LinkContext {
    let params = NegotiatedParams::defaults_at(Modulus::Mod128);
    LinkContext::new(local(), remote(), params, NonZeroU32::new(1200).unwrap())
        .with_version(version)
}

pub(super) fn commands(effects: &Effects) -> Vec<UnnumberedKind> {
    effects
        .transmit
        .iter()
        .map(|frame| {
            let ControlField::U { kind, poll_final: PollFinal::Poll(Poll::Poll) } = frame.control()
            else {
                panic!("an unnumbered command with P set, not {frame:?}");
            };
            kind
        })
        .collect()
}

pub(super) fn calls(ctx: &mut LinkContext) -> (Link, Vec<UnnumberedKind>) {
    let (link, effects) = Link::Disconnected(Disconnected).handle(ctx, Event::ConnectRequest);
    (link, commands(&effects))
}

pub(super) fn unanswered(
    ctx: &mut LinkContext,
    link: Link,
    times: usize,
) -> (Link, Vec<UnnumberedKind>, Effects) {
    let mut asked = Vec::new();
    let mut last = Effects::EMPTY;
    let link = (0..times).fold(link, |link, _| {
        let (link, effects) = link.handle(ctx, Event::T1Expired);
        asked.extend(commands(&effects));
        last = effects;
        link
    });
    (link, asked, last)
}

pub(super) fn answered(ctx: &mut LinkContext, link: Link, kind: Unnumbered) -> (Link, Effects) {
    let answer = remote_to_local::u_response(kind, Final::Final);
    link.handle(ctx, Event::FrameReceived(answer))
}

#[test]
fn a_station_that_answers_nothing_is_asked_two_xids_then_sabme_then_sabm_each_n2_times() {
    use UnnumberedKind::{Sabm, Sabme, Xid};
    let mut ctx = station(Version::Auto);
    let (link, first) = calls(&mut ctx);
    assert_eq!(first, [Xid]);

    let (link, asked, _) = unanswered(&mut ctx, link, 2);
    assert_eq!((link.to_string().as_str(), asked), ("SabmeTried", vec![Xid, Sabme]));
    assert_eq!(ctx.params, NegotiatedParams::defaults_at(Modulus::Mod128));

    let (link, asked, _) = unanswered(&mut ctx, link, 9);
    assert_eq!((link.to_string().as_str(), asked), ("SabmeTried", vec![Sabme; 9]));

    let (link, asked, effects) = unanswered(&mut ctx, link, 1);
    assert_eq!((link.to_string().as_str(), asked), ("SabmSent", vec![Sabm]));
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.t1()));
    assert_eq!(effects.indications, []);
    assert_eq!(ctx.params, NegotiatedParams::v2_0_defaults());

    let (link, asked, _) = unanswered(&mut ctx, link, 9);
    assert_eq!((link.to_string().as_str(), asked), ("SabmSent", vec![Sabm; 9]));

    let (link, asked, effects) = unanswered(&mut ctx, link, 1);
    assert_eq!((link.to_string().as_str(), asked), ("Disconnected", vec![]));
    assert_eq!(effects.indications, [Indication::Error { code: ErrorCode::G }]);
}

#[test]
fn a_station_that_answers_nothing_is_asked_at_the_ports_t1_and_n2_whichever_request_is_out() {
    use UnnumberedKind::{Sabm, Sabme, Xid};
    let eight_seconds = Duration::from_secs(8);
    let port = NegotiatedParams::v2_0_defaults()
        .with_ack_timeout(eight_seconds)
        .with_max_retries(NonZeroU8::new(2).unwrap());
    let mut ctx = LinkContext::new(local(), remote(), port, NonZeroU32::new(1200).unwrap());
    let (link, first) = calls(&mut ctx);
    assert_eq!(first, [Xid]);

    let (link, asked, effects) = unanswered(&mut ctx, link, 3);
    assert_eq!((link.to_string().as_str(), asked), ("SabmeTried", vec![Xid, Sabme, Sabme]));
    assert_eq!(effects.timers, Timers::start(TimerId::T1, eight_seconds));

    let (link, asked, effects) = unanswered(&mut ctx, link, 2);
    assert_eq!((link.to_string().as_str(), asked), ("SabmSent", vec![Sabm; 2]));
    assert_eq!(effects.timers, Timers::start(TimerId::T1, eight_seconds));

    let (link, asked, effects) = unanswered(&mut ctx, link, 1);
    assert_eq!((link.to_string().as_str(), asked), ("Disconnected", vec![]));
    assert_eq!(effects.indications, [Indication::Error { code: ErrorCode::G }]);
}

fn modulus_once_called(version: Version, configured: Modulus) -> Modulus {
    let params = NegotiatedParams::defaults_at(configured);
    let mut ctx = LinkContext::new(local(), remote(), params, NonZeroU32::new(1200).unwrap())
        .with_version(version);
    calls(&mut ctx);
    ctx.modulus()
}

#[test]
fn a_link_is_at_modulo_128_from_the_sabme_that_opens_it() {
    assert_eq!(modulus_once_called(Version::V20Plus, Modulus::Mod8), Modulus::Mod128);
    assert_eq!(modulus_once_called(Version::V22Minus, Modulus::Mod8), Modulus::Mod128);
}

#[test]
fn a_link_is_at_modulo_8_from_the_sabm_that_opens_it() {
    assert_eq!(modulus_once_called(Version::V20, Modulus::Mod128), Modulus::Mod8);
}

#[test]
fn a_dm_or_frmr_to_the_sabme_that_followed_silence_waits_out_t1_before_the_sabm() {
    for refusal in [Unnumbered::Dm, Unnumbered::Frmr] {
        let mut ctx = station(Version::Auto);
        let (link, _) = calls(&mut ctx);
        let (link, _, _) = unanswered(&mut ctx, link, 2);
        let (link, refused) = answered(&mut ctx, link, refusal);
        assert_eq!((link.to_string().as_str(), refused), ("SabmeRefused", Effects::EMPTY));
        let (link, asked, _) = unanswered(&mut ctx, link, 1);
        assert_eq!((link.to_string().as_str(), asked), ("SabmSent", vec![UnnumberedKind::Sabm]));
        assert_eq!(ctx.params, NegotiatedParams::v2_0_defaults());
    }
}

#[test]
fn the_tries_a_call_is_given_end_it_whichever_request_is_out() {
    use UnnumberedKind::{Sabm, Sabme, Xid};
    for (tries, sent) in [
        (2, [vec![Xid; 2], vec![], vec![]].concat()),
        (3, [vec![Xid; 2], vec![Sabme], vec![]].concat()),
        (12, [vec![Xid; 2], vec![Sabme; 10], vec![]].concat()),
        (13, [vec![Xid; 2], vec![Sabme; 10], vec![Sabm]].concat()),
        (14, [vec![Xid; 2], vec![Sabme; 10], vec![Sabm; 2]].concat()),
    ] {
        let mut ctx = station(Version::Auto).with_call_tries(NonZeroU8::new(tries));
        let (link, mut asked) = calls(&mut ctx);
        let (link, again, last) = unanswered(&mut ctx, link, usize::from(tries));
        asked.extend(again);
        assert_eq!((link.to_string().as_str(), asked), ("Disconnected", sent), "{tries}");
        assert_eq!(last.indications, [Indication::Error { code: ErrorCode::G }], "{tries}");
    }
}

#[test]
fn a_call_hung_up_while_its_tentative_sabme_goes_unanswered_ends_with_no_sabm() {
    let mut ctx = station(Version::Auto);
    let (link, _) = calls(&mut ctx);
    let (link, _, _) = unanswered(&mut ctx, link, 2);
    let (link, _) = link.handle(&mut ctx, Event::DisconnectRequest);
    let (link, asked, last) = unanswered(&mut ctx, link, 10);
    assert_eq!(
        (link.to_string().as_str(), asked),
        ("Disconnected", vec![UnnumberedKind::Sabme; 9])
    );
    assert_eq!(last.indications, [Indication::DisconnectConfirm]);
}

fn asked_until_given_up(version: Version, n2: u8) -> Vec<UnnumberedKind> {
    let params = NegotiatedParams::defaults_at(Modulus::Mod128)
        .with_max_retries(NonZeroU8::new(n2).unwrap());
    let mut ctx = LinkContext::new(local(), remote(), params, NonZeroU32::new(1200).unwrap())
        .with_version(version);
    let (link, mut asked) = calls(&mut ctx);
    let (link, again, last) = unanswered(&mut ctx, link, usize::from(n2));
    assert_eq!(link.to_string(), "Disconnected");
    assert_eq!(last.indications, [Indication::Error { code: ErrorCode::G }]);
    asked.extend(again);
    asked
}

#[test]
fn a_silent_station_is_sent_n2_sabms() {
    assert_eq!(asked_until_given_up(Version::V20, 3), [UnnumberedKind::Sabm; 3]);
}

#[test]
fn a_silent_station_is_sent_n2_sabmes() {
    assert_eq!(asked_until_given_up(Version::V20Plus, 3), [UnnumberedKind::Sabme; 3]);
}

#[test]
fn a_silent_station_is_sent_one_sabm_where_n2_is_one() {
    assert_eq!(asked_until_given_up(Version::V20, 1), [UnnumberedKind::Sabm]);
}

#[test]
fn a_silent_station_named_v22_is_asked_two_xids_and_the_call_fails() {
    let mut ctx = station(Version::V22);
    let (link, first) = calls(&mut ctx);
    assert_eq!(first, [UnnumberedKind::Xid]);
    let (link, asked, last) = unanswered(&mut ctx, link, 2);
    assert_eq!((link.to_string().as_str(), asked), ("Disconnected", vec![UnnumberedKind::Xid]));
    assert_eq!(last.indications, [Indication::Error { code: ErrorCode::G }]);
}
