// SPDX-License-Identifier: ISC

use std::num::{NonZeroU16, NonZeroU32};

use bytes::Bytes;
use urf::codec::ax25::{Frame, Unnumbered};
use urf_protocol::ax25::{Final, Modulus, Pid, Poll, Seq, SupervisoryKind};

use super::super::state::{
    Configured, Connected, Disconnected, Effects, ErrorCode, Indication, LinkContext, Mod8Window,
    NegotiatedParams,
};
use super::{Event, Link};
use crate::tests::fixtures::{local, remote, remote_to_local};

fn station(compression: bool) -> LinkContext {
    LinkContext::new(
        local(),
        remote(),
        NegotiatedParams::from(Configured {
            window_size: Mod8Window::new(4).unwrap(),
            max_info_len: NonZeroU16::new(512).unwrap(),
            compression,
            ..Default::default()
        }),
        NonZeroU32::new(1200).unwrap(),
    )
}

fn xid(window: u8, compression: &[u8]) -> Bytes {
    let length = 0x1B + u8::try_from(compression.len()).unwrap();
    let mut info = vec![
        0x82, 0x80, 0x00, length, //
        0x02, 0x02, 0x21, 0x00, //
        0x03, 0x03, 0x82, 0xA4, 0x02, //
        0x06, 0x04, 0x00, 0x00, 0x08, 0x00, //
        0x08, 0x01, window, //
        0x09, 0x04, 0x00, 0x00, 0x10, 0x00, //
        0x0A, 0x01, 0x0C,
    ];
    info.extend_from_slice(compression);
    Bytes::from(info)
}

const OFFERED: [u8; 2] = [0x10, 0x00];
const ACCEPTED: [u8; 2] = [0x11, 0x00];

fn xid_command(window: u8, compression: &[u8]) -> Frame {
    remote_to_local::u_command(Unnumbered::Xid, Poll::Poll).with_info(xid(window, compression))
}

fn xid_answer(window: u8, compression: &[u8]) -> Frame {
    Frame::response_u(remote(), local(), Unnumbered::Xid, Final::Final)
        .with_info(xid(window, compression))
}

fn hears(link: Link, ctx: &mut LinkContext, frame: Frame) -> (Link, Effects) {
    link.handle(ctx, Event::FrameReceived(frame))
}

fn writes(link: Link, ctx: &mut LinkContext) -> (Link, Vec<Frame>) {
    let (link, effects) =
        link.handle(ctx, Event::DataRequest(Pid::NoLayer3, Bytes::from_static(b"line")));
    (link, effects.transmit)
}

fn called(ctx: &mut LinkContext) -> Link {
    let sabm = remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll);
    hears(Link::Disconnected(Disconnected), ctx, sabm).0
}

fn seq(value: u8) -> Seq {
    Seq::new(value, Modulus::Mod8).unwrap()
}

fn peers_i(ns: u8, nr: u8) -> Frame {
    remote_to_local::i_command(ns, nr, b"data")
}

fn peers_rr(nr: u8) -> Frame {
    remote_to_local::s_response(SupervisoryKind::Rr, nr, Final::NotFinal)
}

fn ours(kind: SupervisoryKind, nr: u8) -> Frame {
    Frame::response_s(remote(), local(), kind, seq(nr), Final::NotFinal)
}

fn our_i(ns: u8, nr: u8) -> Frame {
    let line = Bytes::from_static(b"line");
    Frame::command_i(remote(), local(), seq(ns), seq(nr), Poll::NoPoll, Pid::NoLayer3, line)
}

fn numbers(link: &Link) -> [u8; 5] {
    let up: &Connected = link.connected().expect("a link that is up");
    let rx = &up.windows.rx;
    [up.va(), up.vs(), rx.read(), rx.vr(), rx.high()].map(Seq::value)
}

#[test]
fn a_smaller_window_agreed_on_a_link_in_use_holds_new_frames_until_enough_are_acknowledged() {
    let mut ctx = station(false);
    let mut link = called(&mut ctx);
    for ns in 0..4 {
        let (next, sent) = writes(link, &mut ctx);
        assert_eq!(sent, [our_i(ns, 0)]);
        link = next;
    }
    let (link, _) = hears(link, &mut ctx, peers_i(0, 0));
    let (link, effects) = hears(link, &mut ctx, peers_i(2, 0));
    assert_eq!(effects.transmit, [ours(SupervisoryKind::Rej, 1)]);
    let (link, _) = hears(link, &mut ctx, peers_i(3, 0));
    assert_eq!(numbers(&link), [0, 4, 0, 1, 4]);

    let (link, effects) = hears(link, &mut ctx, xid_command(2, &[]));
    assert_eq!(effects.transmit, [xid_answer(2, &[])]);
    assert_eq!(numbers(&link), [0, 4, 0, 1, 4]);
    assert_eq!((link.window(&ctx), link.outstanding()), (2, 4));

    let (link, sent) = writes(link, &mut ctx);
    assert_eq!(sent, []);
    let (link, _) = hears(link, &mut ctx, peers_rr(2));
    let (link, sent) = writes(link, &mut ctx);
    assert_eq!((sent, link.outstanding()), (vec![], 2));
    let (link, _) = hears(link, &mut ctx, peers_rr(3));
    let (link, sent) = writes(link, &mut ctx);
    assert_eq!(sent, [our_i(4, 1)]);

    let (mut link, _) = hears(link, &mut ctx, peers_i(1, 3));
    assert_eq!(numbers(&link), [3, 5, 0, 4, 4]);
    let taken: Vec<Bytes> =
        std::iter::from_fn(|| link.take_rx_data(&ctx)).map(|(_, data, _)| data).collect();
    assert_eq!(taken, vec![Bytes::from_static(b"data"); 4]);
}

#[test]
fn a_larger_window_agreed_on_a_link_in_use_lets_in_a_frame_past_the_old_edge() {
    let mut ctx = station(false);
    let link = called(&mut ctx);
    let (link, sent) = writes(link, &mut ctx);
    assert_eq!(sent, [our_i(0, 0)]);
    let (link, _) = hears(link, &mut ctx, xid_command(2, &[]));

    let (link, effects) = hears(link, &mut ctx, peers_i(3, 0));
    assert_eq!(effects.indications, [Indication::Error { code: ErrorCode::P }]);
    assert_eq!(effects.transmit, [ours(SupervisoryKind::Rej, 0)]);
    assert_eq!(numbers(&link), [0, 1, 0, 0, 0]);

    let (link, effects) = hears(link, &mut ctx, xid_command(4, &[]));
    assert_eq!(effects.transmit, [xid_answer(4, &[])]);
    assert_eq!(numbers(&link), [0, 1, 0, 0, 0]);
    assert_eq!((link.window(&ctx), link.outstanding()), (4, 1));

    let (link, effects) = hears(link, &mut ctx, peers_i(3, 0));
    assert_eq!(effects.indications, []);
    assert_eq!(numbers(&link), [0, 1, 0, 0, 4]);
    let link = (0..3).fold(link, |link, ns| hears(link, &mut ctx, peers_i(ns, 0)).0);
    assert_eq!(numbers(&link), [0, 1, 0, 4, 4]);
}

#[test]
fn a_window_agreed_below_what_the_session_has_not_taken_says_rnr_and_one_above_it_says_rr() {
    let mut ctx = station(false);
    let link = called(&mut ctx);
    let link = (0..3).fold(link, |link, ns| hears(link, &mut ctx, peers_i(ns, 0)).0);

    let (link, effects) = hears(link, &mut ctx, xid_command(2, &[]));
    assert_eq!(effects.transmit, [ours(SupervisoryKind::Rnr, 3), xid_answer(2, &[])]);
    assert_eq!(numbers(&link), [0, 0, 0, 3, 3]);

    let (mut link, effects) = hears(link, &mut ctx, xid_command(4, &[]));
    assert_eq!(effects.transmit, [ours(SupervisoryKind::Rr, 3), xid_answer(4, &[])]);
    assert_eq!(numbers(&link), [0, 0, 0, 3, 3]);

    let (_, data, effects) = link.take_rx_data(&ctx).expect("the first of the three");
    assert_eq!((&data[..], effects.transmit), (&b"data"[..], vec![]));
}

#[test]
fn compression_is_agreed_on_a_link_no_i_frame_has_crossed_and_on_no_other() {
    type Before = fn(Link, &mut LinkContext) -> Link;
    let unused: Before = |link, _| link;
    let sent: Before = |link, ctx| writes(link, ctx).0;
    let heard: Before = |link, ctx| hears(link, ctx, peers_i(0, 0)).0;
    let acknowledged: Before = |link, ctx| {
        (0..8).fold(link, |link, ns| {
            let link = writes(link, ctx).0;
            hears(link, ctx, peers_rr((ns + 1) % 8)).0
        })
    };
    for (before, said, agreed) in [
        (unused, &ACCEPTED[..], true),
        (sent, &[], false),
        (heard, &[], false),
        (acknowledged, &[], false),
    ] {
        let mut ctx = station(true);
        let link = called(&mut ctx);
        let link = before(link, &mut ctx);
        let (_, effects) = hears(link, &mut ctx, xid_command(4, &OFFERED));
        assert_eq!(effects.transmit, [xid_answer(4, said)]);
        assert_eq!(ctx.compression(), agreed);
    }
}

#[test]
fn compression_agreed_before_data_crossed_stays_while_the_peer_still_offers_it() {
    let mut ctx = station(true);
    let link = called(&mut ctx);
    let (link, _) = hears(link, &mut ctx, xid_command(4, &OFFERED));
    let (link, _) = writes(link, &mut ctx);

    let (link, effects) = hears(link, &mut ctx, xid_command(4, &OFFERED));
    assert_eq!(effects.transmit, [xid_answer(4, &ACCEPTED)]);
    assert!(ctx.compression());

    let (link, effects) = hears(link, &mut ctx, xid_command(4, &[]));
    assert_eq!(effects.transmit, [xid_answer(4, &[])]);
    assert!(!ctx.compression());

    let (_, effects) = hears(link, &mut ctx, xid_command(4, &OFFERED));
    assert_eq!(effects.transmit, [xid_answer(4, &[])]);
    assert!(!ctx.compression());
}

#[test]
fn an_xid_that_cannot_be_read_accepts_no_compression_and_ends_none() {
    const AS_CONFIGURED: [u8; 31] = [
        0x82, 0x80, 0x00, 0x1B, //
        0x02, 0x02, 0x21, 0x00, //
        0x03, 0x03, 0x82, 0xA4, 0x02, //
        0x06, 0x04, 0x00, 0x00, 0x10, 0x00, //
        0x08, 0x01, 0x04, //
        0x09, 0x04, 0x00, 0x00, 0x0B, 0xB8, //
        0x0A, 0x01, 0x0A,
    ];
    let unreadable = || {
        remote_to_local::u_command(Unnumbered::Xid, Poll::Poll)
            .with_info(Bytes::from_static(&[0x82]))
    };
    let mut ctx = station(true);
    let link = called(&mut ctx);
    let (link, effects) = hears(link, &mut ctx, unreadable());
    let answer = Frame::response_u(remote(), local(), Unnumbered::Xid, Final::Final)
        .with_info(Bytes::from_static(&AS_CONFIGURED));
    assert_eq!(effects.transmit, [answer]);
    assert!(!ctx.compression());

    let (link, _) = hears(link, &mut ctx, xid_command(4, &OFFERED));
    let (_, effects) = hears(link, &mut ctx, unreadable());
    assert_eq!(effects.transmit, [xid_answer(4, &ACCEPTED)]);
    assert!(ctx.compression());
}

fn window(k: u8) -> crate::seq::Window<127> {
    crate::seq::Window::new(k).unwrap()
}

#[test]
fn a_window_asked_for_before_the_link_is_up_is_where_it_starts_and_not_its_limit() {
    let mut ctx = station(false);
    Link::Disconnected(Disconnected).hold_at_most(&mut ctx, window(2));
    let mut link = called(&mut ctx);
    assert_eq!(link.window(&ctx), 2);
    for (asked, in_force) in [(3, 3), (4, 4), (1, 1), (100, 4)] {
        link.hold_at_most(&mut ctx, window(asked));
        assert_eq!(link.window(&ctx), in_force, "{asked} asked for");
    }
}

#[test]
fn a_window_asked_for_bounds_what_is_sent_and_not_what_is_received_or_offered() {
    let mut ctx = station(false);
    Link::Disconnected(Disconnected).hold_at_most(&mut ctx, window(2));
    let link = called(&mut ctx);
    let link = (0..4).fold(link, |link, ns| {
        let (link, effects) = hears(link, &mut ctx, peers_i(ns, 0));
        assert_eq!(effects.indications, []);
        link
    });
    assert_eq!(numbers(&link), [0, 0, 0, 4, 4]);
    let (link, effects) = hears(link, &mut ctx, xid_command(7, &[]));
    assert_eq!(effects.transmit[0], xid_answer(4, &[]));
    assert_eq!(link.window(&ctx), 2);
}

#[test]
fn a_window_asked_for_goes_no_higher_than_the_peers_xid_until_the_link_starts_over() {
    let mut ctx = station(false);
    Link::Disconnected(Disconnected).hold_at_most(&mut ctx, window(2));
    let link = called(&mut ctx);
    let (mut link, _) = hears(link, &mut ctx, xid_command(3, &[]));
    assert_eq!(link.window(&ctx), 2);
    link.hold_at_most(&mut ctx, window(7));
    assert_eq!(link.window(&ctx), 3);

    link.hold_at_most(&mut ctx, window(2));
    let (mut link, _) = hears(link, &mut ctx, peers_i(0, 0));
    let _ = link.take_rx_data(&ctx);
    let sabm = remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll);
    let (mut link, _) = hears(link, &mut ctx, sabm);
    assert_eq!(numbers(&link), [0, 0, 0, 0, 0]);
    assert_eq!(link.window(&ctx), 2, "what was asked for holds on the link started over");
    link.hold_at_most(&mut ctx, window(7));
    assert_eq!(link.window(&ctx), 4, "and so does what the port gives");
}

#[test]
fn a_link_at_modulo_128_that_negotiated_nothing_sends_no_more_at_once_than_its_port_gives() {
    let mut ctx = station(false);
    let dm = || remote_to_local::u_response(Unnumbered::Dm, Final::Final);
    let (link, _) = Link::Disconnected(Disconnected).handle(&mut ctx, Event::ConnectRequest);
    let (link, _) = hears(link, &mut ctx, dm());
    let ua = remote_to_local::u_response(Unnumbered::Ua, Final::Final);
    let (link, _) = hears(link, &mut ctx, ua);
    let (mut link, _) = hears(link, &mut ctx, dm());
    assert_eq!(ctx.modulus(), Modulus::Mod128);
    assert_eq!(link.window(&ctx), 4);
    link.hold_at_most(&mut ctx, window(100));
    assert_eq!(link.window(&ctx), 4);
}
