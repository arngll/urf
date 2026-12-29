// SPDX-License-Identifier: ISC

use std::num::NonZeroU32;
use std::time::Duration;

use bytes::Bytes;
use urf::ax25::codec::{Frame, Unnumbered};
use urf_protocol::ax25::{
    ControlField, Final, Modulus, Pid, Poll, PollFinal, Seq, SupervisoryKind,
};

use super::super::state::{
    Disconnected, Indication, LinkContext, NegotiatedParams, TimerId, Timers,
};
use super::{Event, Link};
use crate::tests::fixtures::{local, remote, remote_to_local};
use crate::timers::TimerChange;

fn station() -> LinkContext {
    LinkContext::new(
        local(),
        remote(),
        NegotiatedParams::defaults_at(Modulus::Mod128),
        NonZeroU32::new(1200).unwrap(),
    )
}

fn hears(link: Link, ctx: &mut LinkContext, frames: Vec<Frame>) -> (Link, Vec<Frame>) {
    let mut sent = Vec::new();
    let link = frames.into_iter().fold(link, |link, frame| {
        let (link, effects) = link.handle(ctx, Event::FrameReceived(frame));
        sent.extend(effects.transmit);
        link
    });
    (link, sent)
}

fn up_by(ctx: &mut LinkContext, call: Unnumbered) -> Link {
    let call = remote_to_local::u_command(call, Poll::Poll);
    let (link, _) = hears(Link::Disconnected(Disconnected), ctx, vec![call]);
    assert!(matches!(link, Link::Connected(_)), "{link}");
    link
}

fn sending(ctx: &mut LinkContext, call: Unnumbered, frames: u8) -> Link {
    (0..frames).fold(up_by(ctx, call), |link, n| {
        let text = Bytes::copy_from_slice(&[n]);
        let (link, effects) = link.handle(ctx, Event::DataRequest(Pid::NoLayer3, text));
        assert_eq!(sent_again(&effects.transmit), [n]);
        link
    })
}

fn sent_again(frames: &[Frame]) -> Vec<u8> {
    frames
        .iter()
        .map(|frame| {
            let ControlField::I { ns, .. } = frame.control() else {
                panic!("an I frame, not {frame:?}");
            };
            assert_eq!(frame.info()[..], [ns.value()]);
            ns.value()
        })
        .collect()
}

fn peers_srej(modulus: Modulus, nr: u8, f: Final, info: &'static [u8]) -> Frame {
    let nr = Seq::new(nr, modulus).unwrap();
    Frame::response_s(local(), remote(), SupervisoryKind::Srej, nr, f)
        .with_info(Bytes::from_static(info))
}

#[test]
fn an_srej_that_lists_further_frames_has_each_sent_again_in_order_and_once() {
    for (call, modulus, info, again) in [
        (Unnumbered::Sabme, Modulus::Mod128, &[0x06, 0x08][..], &[1, 3, 4][..]),
        (Unnumbered::Sabme, Modulus::Mod128, &[0x08, 0x06], &[1, 4, 3]),
        (Unnumbered::Sabme, Modulus::Mod128, &[0x02, 0x06, 0x06], &[1, 3]),
        (Unnumbered::Sabme, Modulus::Mod128, &[0x06, 0xFE], &[1, 3]),
        (Unnumbered::Sabme, Modulus::Mod128, &[], &[1]),
        (Unnumbered::Sabm, Modulus::Mod8, &[0x60, 0x80], &[1, 3, 4]),
    ] {
        let mut ctx = station();
        let link = sending(&mut ctx, call, 5);
        let srej = peers_srej(modulus, 1, Final::NotFinal, info);
        let (_, sent) = hears(link, &mut ctx, vec![srej]);
        assert_eq!(sent_again(&sent), again, "{modulus:?} {info:02X?}");
    }
}

#[test]
fn an_srej_whose_list_cannot_be_read_has_the_frame_its_nr_names_sent_again_and_no_other() {
    for (call, modulus, info) in [
        (Unnumbered::Sabme, Modulus::Mod128, &[0x06, 0x09][..]),
        (Unnumbered::Sabme, Modulus::Mod128, &[0x07]),
        (Unnumbered::Sabm, Modulus::Mod8, &[0x60, 0x90]),
        (Unnumbered::Sabm, Modulus::Mod8, &[0x61]),
    ] {
        let mut ctx = station();
        let link = sending(&mut ctx, call, 5);
        let srej = peers_srej(modulus, 1, Final::NotFinal, info);
        let (_, effects) = link.handle(&mut ctx, Event::FrameReceived(srej));
        assert_eq!(sent_again(&effects.transmit), [1], "{modulus:?} {info:02X?}");
        let list = Bytes::from_static(info);
        assert_eq!(effects.indications, [Indication::SrejListUnreadable { list }]);
    }
}

#[test]
fn an_srej_with_f_clear_acknowledges_nothing_and_an_earlier_frame_can_still_be_asked_for() {
    let mut ctx = station();
    let link = sending(&mut ctx, Unnumbered::Sabme, 4);
    let srej = |nr| peers_srej(Modulus::Mod128, nr, Final::NotFinal, &[]);
    let (link, sent) = hears(link, &mut ctx, vec![srej(1), srej(3), srej(1)]);
    assert_eq!(sent_again(&sent), [1, 3, 1]);
    assert_eq!(link.connected().unwrap().va().value(), 0);
    let nr = Seq::new(1, Modulus::Mod128).unwrap();
    let rr = Frame::response_s(local(), remote(), SupervisoryKind::Rr, nr, Final::NotFinal);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(rr));
    assert_eq!(effects.indications, []);
    assert_eq!(link.connected().unwrap().va().value(), 1);
}

#[test]
fn an_srej_with_f_set_acknowledges_what_comes_before_its_nr() {
    let mut ctx = station();
    let link = sending(&mut ctx, Unnumbered::Sabme, 4);
    let srej = peers_srej(Modulus::Mod128, 2, Final::Final, &[]);
    let (link, sent) = hears(link, &mut ctx, vec![srej]);
    assert_eq!(sent_again(&sent), [2]);
    assert_eq!(link.connected().unwrap().va().value(), 2);
}

fn t1_started() -> Timers {
    Timers::start(TimerId::T1, Duration::from_millis(3680)).and_stop(TimerId::T3)
}

fn t1_stopped() -> Timers {
    Timers::stop(TimerId::T1).and_start(TimerId::T3, Duration::from_secs(180))
}

#[test]
fn an_srej_with_f_clear_starts_t1_on_the_frame_it_has_sent_again() {
    let mut ctx = station();
    let link = sending(&mut ctx, Unnumbered::Sabme, 4);
    let srej = peers_srej(Modulus::Mod128, 1, Final::NotFinal, &[]);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(srej));
    assert_eq!(sent_again(&effects.transmit), [1]);
    assert_eq!(effects.timers, t1_started());
    assert_eq!(numbers(&link), (0, 4));
}

#[test]
fn an_srej_with_f_set_starts_t1_on_the_frame_it_has_sent_again() {
    let mut ctx = station();
    let link = sending(&mut ctx, Unnumbered::Sabme, 4);
    let srej = peers_srej(Modulus::Mod128, 2, Final::Final, &[]);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(srej));
    assert_eq!(sent_again(&effects.transmit), [2]);
    assert_eq!(effects.timers, t1_started());
    assert_eq!(numbers(&link), (2, 4));
}

#[test]
fn an_srej_with_f_set_that_acknowledges_everything_stops_t1() {
    let mut ctx = station();
    let link = sending(&mut ctx, Unnumbered::Sabme, 4);
    let srej = peers_srej(Modulus::Mod128, 4, Final::Final, &[]);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(srej));
    assert_eq!(effects.transmit, []);
    assert_eq!(effects.timers, t1_stopped());
    assert_eq!(numbers(&link), (4, 4));
}

#[test]
fn an_srej_with_nothing_outstanding_leaves_t3_watching_the_link() {
    let mut ctx = station();
    let link = up_by(&mut ctx, Unnumbered::Sabme);
    let srej = peers_srej(Modulus::Mod128, 0, Final::NotFinal, &[]);
    let (_, effects) = link.handle(&mut ctx, Event::FrameReceived(srej));
    assert_eq!(effects.transmit, []);
    assert_eq!(effects.timers, t1_stopped());
}

const SREJ_MULTIFRAME_128: [u8; 3] = [0x84, 0xA8, 0x22];
const SREJ_128: [u8; 3] = [0x84, 0xA8, 0x02];
const REJ_128: [u8; 3] = [0x82, 0xA8, 0x02];

fn naming([a, b, c]: [u8; 3], window: u8) -> Bytes {
    let xid = [0x82, 0x80, 0x00, 0x08, 0x03, 0x03, a, b, c, 0x08, 0x01, window];
    Bytes::copy_from_slice(&xid)
}

fn peers_xid(hdlc: [u8; 3], window: u8) -> Frame {
    remote_to_local::u_command(Unnumbered::Xid, Poll::Poll).with_info(naming(hdlc, window))
}

fn called(ctx: &mut LinkContext, hdlc: [u8; 3], window: u8, call: Unnumbered) -> Link {
    let call = remote_to_local::u_command(call, Poll::Poll);
    let frames = vec![peers_xid(hdlc, window), call];
    let (link, _) = hears(Link::Disconnected(Disconnected), ctx, frames);
    assert!(matches!(link, Link::Connected(_)), "{link}");
    link
}

fn calling(ctx: &mut LinkContext, hdlc: [u8; 3], window: u8) -> Link {
    let (link, _) = Link::Disconnected(Disconnected).handle(ctx, Event::ConnectRequest);
    let answer = remote_to_local::u_response(Unnumbered::Xid, Final::Final);
    let ua = remote_to_local::u_response(Unnumbered::Ua, Final::Final);
    let frames = vec![answer.with_info(naming(hdlc, window)), ua];
    let (link, _) = hears(link, ctx, frames);
    assert!(matches!(link, Link::Connected(_)), "{link}");
    link
}

fn peers_i(modulus: Modulus, ns: u8) -> Frame {
    let ns = Seq::new(ns, modulus).unwrap();
    let text = Bytes::copy_from_slice(&[ns.value()]);
    let nr = Seq::zero(modulus);
    Frame::command_i(local(), remote(), ns, nr, Poll::NoPoll, Pid::NoLayer3, text)
}

type Asked = (SupervisoryKind, u8, Final, Vec<u8>);

fn asked_for(frames: &[Frame]) -> Vec<Asked> {
    frames
        .iter()
        .map(|frame| {
            let ControlField::S { kind, nr, poll_final: PollFinal::Final(f) } = frame.control()
            else {
                panic!("an S frame response, not {frame:?}");
            };
            (kind, nr.value(), f, frame.info().to_vec())
        })
        .collect()
}

fn taken(link: &mut Link, ctx: &LinkContext) -> Vec<u8> {
    std::iter::from_fn(|| link.take_rx_data(ctx)).map(|(_, text, _)| text[0]).collect()
}

fn hears_all_but(link: Link, ctx: &mut LinkContext, numbers: &[u8]) -> (Link, Vec<Asked>) {
    let modulus = ctx.modulus();
    let frames = numbers.iter().map(|&ns| peers_i(modulus, ns)).collect();
    let (link, sent) = hears(link, ctx, frames);
    (link, asked_for(&sent))
}

#[test]
fn a_link_whose_xids_settled_selective_reject_asks_for_the_lost_frame_and_keeps_the_others() {
    for hdlc in [SREJ_MULTIFRAME_128, SREJ_128, [0x86, 0xA8, 0x22], [0x80, 0xA8, 0x22]] {
        let called = |ctx: &mut _| called(ctx, hdlc, 32, Unnumbered::Sabme);
        let calling = |ctx: &mut _| calling(ctx, hdlc, 32);
        for up in [&called as &dyn Fn(&mut LinkContext) -> Link, &calling] {
            let mut ctx = station();
            let link = up(&mut ctx);
            let (link, asked) = hears_all_but(link, &mut ctx, &[0, 2, 3]);
            assert_eq!(asked, [(SupervisoryKind::Srej, 1, Final::Final, vec![])], "{hdlc:02X?}");
            let (mut link, asked) = hears_all_but(link, &mut ctx, &[1]);
            assert_eq!(asked, [], "{hdlc:02X?}");
            assert_eq!(taken(&mut link, &ctx), [0, 1, 2, 3], "{hdlc:02X?}");
        }
    }
}

#[test]
fn a_link_whose_xids_settled_implicit_reject_asks_with_rej() {
    let mut ctx = station();
    let link = called(&mut ctx, REJ_128, 32, Unnumbered::Sabme);
    let (_, asked) = hears_all_but(link, &mut ctx, &[0, 2, 3]);
    assert_eq!(asked, [(SupervisoryKind::Rej, 1, Final::NotFinal, vec![])]);
}

#[test]
fn a_link_made_with_no_xid_asks_with_rej_at_either_modulus() {
    for call in [Unnumbered::Sabm, Unnumbered::Sabme] {
        let mut ctx = station();
        let link = up_by(&mut ctx, call);
        let (_, asked) = hears_all_but(link, &mut ctx, &[0, 2, 3]);
        assert_eq!(asked, [(SupervisoryKind::Rej, 1, Final::NotFinal, vec![])], "{call:?}");
    }
}

#[test]
fn a_peers_xid_on_a_link_that_is_up_changes_how_it_asks_for_a_lost_frame() {
    let mut ctx = station();
    let link = up_by(&mut ctx, Unnumbered::Sabme);
    let (link, answer) = hears(link, &mut ctx, vec![peers_xid(SREJ_MULTIFRAME_128, 32)]);
    assert_eq!(answer[0].info()[8..13], [0x03, 0x03, 0x84, 0xA8, 0x22]);
    let (link, asked) = hears_all_but(link, &mut ctx, &[0, 2]);
    assert_eq!(asked, [(SupervisoryKind::Srej, 1, Final::Final, vec![])]);

    let (link, answer) = hears(link, &mut ctx, vec![peers_xid(REJ_128, 32)]);
    assert_eq!(answer[0].info()[8..13], [0x03, 0x03, 0x82, 0xA8, 0x02]);
    let (_, asked) = hears_all_but(link, &mut ctx, &[4]);
    assert_eq!(asked, [(SupervisoryKind::Rej, 1, Final::NotFinal, vec![])]);
}

const SREJ_MULTIFRAME_8: [u8; 3] = [0x84, 0xA4, 0x22];

#[test]
fn a_modulo_8_link_whose_xids_settled_selective_reject_runs_it_whichever_end_called() {
    for hdlc in [SREJ_MULTIFRAME_8, [0x84, 0xA4, 0x02], [0x22, 0xA4, 0x86], [0x22, 0xA4, 0x80]] {
        let called = |ctx: &mut _| called(ctx, hdlc, 4, Unnumbered::Sabm);
        let calling = |ctx: &mut _| calling(ctx, hdlc, 4);
        for up in [&called as &dyn Fn(&mut LinkContext) -> Link, &calling] {
            let mut ctx = station();
            let link = up(&mut ctx);
            assert_eq!(ctx.modulus(), Modulus::Mod8);
            let (link, asked) = hears_all_but(link, &mut ctx, &[0, 2, 3]);
            assert_eq!(asked, [(SupervisoryKind::Srej, 1, Final::Final, vec![])], "{hdlc:02X?}");
            let (mut link, asked) = hears_all_but(link, &mut ctx, &[1]);
            assert_eq!(asked, [], "{hdlc:02X?}");
            assert_eq!(taken(&mut link, &ctx), [0, 1, 2, 3], "{hdlc:02X?}");
        }
    }
}

#[test]
fn a_modulo_8_link_whose_xids_settled_implicit_reject_asks_with_rej() {
    let rej = [0x82, 0xA4, 0x02];
    let mut ctx = station();
    let link = called(&mut ctx, rej, 4, Unnumbered::Sabm);
    let (_, asked) = hears_all_but(link, &mut ctx, &[0, 2, 3]);
    assert_eq!(asked, [(SupervisoryKind::Rej, 1, Final::NotFinal, vec![])]);
    let mut ctx = station();
    let link = calling(&mut ctx, rej, 4);
    let (_, asked) = hears_all_but(link, &mut ctx, &[0, 2, 3]);
    assert_eq!(asked, [(SupervisoryKind::Rej, 1, Final::NotFinal, vec![])]);
}

#[test]
fn a_modulo_8_link_that_settles_selective_reject_runs_it_where_both_ends_have_a_window_of_7() {
    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_MULTIFRAME_8, 7);
    let (link, asked) = hears_all_but(link, &mut ctx, &[0, 2]);
    assert_eq!(asked, [(SupervisoryKind::Srej, 1, Final::Final, vec![])]);
    let (mut link, asked) = hears_all_but(link, &mut ctx, &[1, 3]);
    assert_eq!(asked, []);
    assert_eq!(taken(&mut link, &ctx), [0, 1, 2, 3]);
}

fn hears_and_reads(link: Link, ctx: &mut LinkContext, numbers: &[u8]) -> Link {
    numbers.iter().fold(link, |link, &ns| {
        let (mut link, asked) = hears_all_but(link, ctx, &[ns]);
        assert_eq!(asked, []);
        assert_eq!(taken(&mut link, ctx), [ns]);
        link
    })
}

#[test]
fn frames_sent_again_with_nothing_lost_draw_no_rej_on_a_modulo_8_link_with_selective_reject() {
    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_MULTIFRAME_8, 7);
    let link = hears_and_reads(link, &mut ctx, &[0, 1, 2, 3]);
    let (_, asked) = hears_all_but(link, &mut ctx, &[1, 2, 3]);
    assert_eq!(asked, []);
}

#[test]
fn a_modulo_8_link_with_implicit_reject_keeps_a_window_of_7_and_rejects_a_frame_it_cannot_place() {
    let mut ctx = station();
    let link = up_by(&mut ctx, Unnumbered::Sabm);
    let link = hears_and_reads(link, &mut ctx, &[0, 1, 2, 3, 4]);
    let (_, asked) = hears_all_but(link, &mut ctx, &[1, 2, 3, 4]);
    let rej = (SupervisoryKind::Rej, 5, Final::NotFinal, vec![]);
    assert_eq!(asked, [rej]);
}

#[test]
fn a_frame_past_the_window_draws_nothing_until_the_selectively_rejected_one_has_arrived() {
    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_MULTIFRAME_128, 4);
    let (link, asked) = hears_all_but(link, &mut ctx, &[0, 2]);
    assert_eq!(asked, [(SupervisoryKind::Srej, 1, Final::Final, vec![])]);
    let (link, asked) = hears_all_but(link, &mut ctx, &[4]);
    assert_eq!(asked, []);
    let (mut link, asked) = hears_all_but(link, &mut ctx, &[1, 4]);
    assert_eq!(asked, [(SupervisoryKind::Rej, 3, Final::NotFinal, vec![])]);
    assert_eq!(taken(&mut link, &ctx), [0, 1, 2]);
}

#[test]
fn a_dropped_frame_is_asked_for_once_every_selectively_rejected_one_has_arrived() {
    let rej = |nr| (SupervisoryKind::Rej, nr, Final::NotFinal, vec![]);
    for hdlc in [SREJ_MULTIFRAME_128, SREJ_128] {
        let mut ctx = station();
        let link = calling(&mut ctx, hdlc, 4);
        let (link, asked) = hears_all_but(link, &mut ctx, &[0, 2, 3, 4]);
        assert_eq!(asked, [(SupervisoryKind::Srej, 1, Final::Final, vec![])], "{hdlc:02X?}");
        let (mut link, asked) = hears_all_but(link, &mut ctx, &[1]);
        assert_eq!(asked, [rej(4)], "{hdlc:02X?}");
        assert_eq!(taken(&mut link, &ctx), [0, 1, 2, 3], "{hdlc:02X?}");
        let (mut link, asked) = hears_all_but(link, &mut ctx, &[4]);
        assert_eq!(asked, [], "{hdlc:02X?}");
        assert_eq!(taken(&mut link, &ctx), [4], "{hdlc:02X?}");
    }
}

#[test]
fn at_modulo_8_a_new_frame_past_the_window_of_a_session_that_lags_is_asked_for_after_the_lost_one()
{
    for hdlc in [SREJ_MULTIFRAME_8, [0x84, 0xA4, 0x02]] {
        let mut ctx = station();
        let link = calling(&mut ctx, hdlc, 4);
        let (link, asked) = hears_all_but(link, &mut ctx, &[0, 2, 3]);
        assert_eq!(asked, [(SupervisoryKind::Srej, 1, Final::Final, vec![])], "{hdlc:02X?}");
        let (link, asked) = hears_all_but(link, &mut ctx, &[4]);
        assert_eq!(asked, [], "{hdlc:02X?}");
        let (mut link, asked) = hears_all_but(link, &mut ctx, &[1]);
        assert_eq!(asked, [(SupervisoryKind::Rej, 4, Final::NotFinal, vec![])], "{hdlc:02X?}");
        assert_eq!(taken(&mut link, &ctx), [0, 1, 2, 3], "{hdlc:02X?}");
        let (mut link, asked) = hears_all_but(link, &mut ctx, &[4]);
        assert_eq!(asked, [], "{hdlc:02X?}");
        assert_eq!(taken(&mut link, &ctx), [4], "{hdlc:02X?}");
    }
}

#[test]
fn at_modulo_8_with_implicit_reject_a_new_frame_past_the_window_draws_a_rej_unless_one_stands() {
    let rej = |nr| (SupervisoryKind::Rej, nr, Final::NotFinal, vec![]);
    let mut ctx = station();
    let link = calling(&mut ctx, [0x82, 0xA4, 0x02], 4);
    let (link, asked) = hears_all_but(link, &mut ctx, &[0, 2, 3, 4]);
    assert_eq!(asked, [rej(1)]);
    let (mut link, asked) = hears_all_but(link, &mut ctx, &[1]);
    assert_eq!(asked, []);
    assert_eq!(taken(&mut link, &ctx), [0, 1, 2, 3]);

    let mut ctx = station();
    let link = calling(&mut ctx, [0x82, 0xA4, 0x02], 4);
    let (link, asked) = hears_all_but(link, &mut ctx, &[2, 0]);
    assert_eq!(asked, [rej(0)]);
    let (_, asked) = hears_all_but(link, &mut ctx, &[4]);
    assert_eq!(asked, [rej(1)]);
}

#[test]
fn a_dropped_frame_is_not_asked_for_until_the_last_selectively_rejected_one_has_arrived() {
    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_MULTIFRAME_128, 4);
    let (link, asked) = hears_all_but(link, &mut ctx, &[0, 3]);
    assert_eq!(asked, [(SupervisoryKind::Srej, 1, Final::Final, vec![0x04])]);
    let (link, asked) = hears_all_but(link, &mut ctx, &[4, 1]);
    assert_eq!(asked, []);
    let (_, asked) = hears_all_but(link, &mut ctx, &[2]);
    assert_eq!(asked, [(SupervisoryKind::Rej, 4, Final::NotFinal, vec![])]);
}

#[test]
fn a_dropped_frame_that_has_come_again_is_not_asked_for() {
    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_MULTIFRAME_128, 4);
    let (link, asked) = hears_all_but(link, &mut ctx, &[0, 3]);
    assert_eq!(asked, [(SupervisoryKind::Srej, 1, Final::Final, vec![0x04])]);
    let (mut link, asked) = hears_all_but(link, &mut ctx, &[4, 1]);
    assert_eq!(asked, []);
    assert_eq!(taken(&mut link, &ctx), [0, 1]);
    let (mut link, asked) = hears_all_but(link, &mut ctx, &[4, 2]);
    assert_eq!(asked, []);
    assert_eq!(taken(&mut link, &ctx), [2, 3, 4]);
}

#[test]
fn a_gap_of_several_frames_draws_one_srej_that_lists_them_where_both_ends_agreed_to_the_form() {
    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_MULTIFRAME_128, 32);
    let (link, asked) = hears_all_but(link, &mut ctx, &[0, 4]);
    assert_eq!(asked, [(SupervisoryKind::Srej, 1, Final::Final, vec![0x04, 0x06])]);
    let (link, asked) = hears_all_but(link, &mut ctx, &[6]);
    assert_eq!(asked, [(SupervisoryKind::Srej, 5, Final::NotFinal, vec![])]);
    let (mut link, asked) = hears_all_but(link, &mut ctx, &[1, 2, 3, 5]);
    assert_eq!(asked, []);
    assert_eq!(taken(&mut link, &ctx), [0, 1, 2, 3, 4, 5, 6]);

    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_MULTIFRAME_8, 5);
    let (_, asked) = hears_all_but(link, &mut ctx, &[0, 3]);
    assert_eq!(asked, [(SupervisoryKind::Srej, 1, Final::Final, vec![0x40])]);
}

#[test]
fn a_gap_of_several_frames_draws_an_srej_for_each_where_the_form_was_not_agreed() {
    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_128, 32);
    let (_, asked) = hears_all_but(link, &mut ctx, &[0, 4]);
    let srej = |nr, f| (SupervisoryKind::Srej, nr, f, vec![]);
    assert_eq!(asked, [srej(1, Final::Final), srej(2, Final::NotFinal), srej(3, Final::NotFinal)]);
}

#[test]
fn a_gap_of_more_than_eight_frames_draws_rej_though_the_multiframe_form_was_agreed() {
    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_MULTIFRAME_128, 32);
    let (_, asked) = hears_all_but(link, &mut ctx, &[0, 9]);
    assert_eq!(asked, [(SupervisoryKind::Srej, 1, Final::Final, vec![4, 6, 8, 10, 12, 14, 16])]);

    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_MULTIFRAME_128, 32);
    let (_, asked) = hears_all_but(link, &mut ctx, &[0, 10]);
    assert_eq!(asked, [(SupervisoryKind::Rej, 1, Final::NotFinal, vec![])]);
}

#[test]
fn an_srej_has_f_set_where_its_nr_is_vr_and_clear_where_it_is_further_on() {
    for (hdlc, window, modulus) in [
        (SREJ_MULTIFRAME_128, 32, Modulus::Mod128),
        (SREJ_128, 32, Modulus::Mod128),
        (SREJ_MULTIFRAME_8, 4, Modulus::Mod8),
        ([0x84, 0xA4, 0x02], 4, Modulus::Mod8),
    ] {
        let mut ctx = station();
        let link = calling(&mut ctx, hdlc, window);
        assert_eq!(ctx.modulus(), modulus);
        let (link, asked) = hears_all_but(link, &mut ctx, &[1]);
        assert_eq!(asked, [(SupervisoryKind::Srej, 0, Final::Final, vec![])], "{hdlc:02X?}");
        let (link, asked) = hears_all_but(link, &mut ctx, &[3]);
        assert_eq!(asked, [(SupervisoryKind::Srej, 2, Final::NotFinal, vec![])], "{hdlc:02X?}");
        let (_, asked) = hears_all_but(link, &mut ctx, &[0, 2]);
        assert_eq!(asked, [], "{hdlc:02X?}");
    }
}

#[test]
fn an_srej_that_lists_a_gap_past_vr_has_f_clear() {
    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_MULTIFRAME_128, 32);
    let (link, asked) = hears_all_but(link, &mut ctx, &[0, 3]);
    assert_eq!(asked, [(SupervisoryKind::Srej, 1, Final::Final, vec![0x04])]);
    let (_, asked) = hears_all_but(link, &mut ctx, &[6]);
    assert_eq!(asked, [(SupervisoryKind::Srej, 4, Final::NotFinal, vec![0x0A])]);
}

fn polled(link: Link, ctx: &mut LinkContext, ns: u8) -> (Link, Vec<Asked>) {
    let ns = Seq::new(ns, ctx.modulus()).unwrap();
    let text = Bytes::copy_from_slice(&[ns.value()]);
    let nr = Seq::zero(ctx.modulus());
    let frame = Frame::command_i(local(), remote(), ns, nr, Poll::Poll, Pid::NoLayer3, text);
    let (link, sent) = hears(link, ctx, vec![frame]);
    (link, asked_for(&sent))
}

#[test]
fn a_poll_heard_once_the_srejs_have_gone_is_answered_with_one_srej_at_vr_where_the_form_is_plain() {
    let srej = |nr, f| (SupervisoryKind::Srej, nr, f, vec![]);
    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_128, 32);
    let (link, asked) = hears_all_but(link, &mut ctx, &[2]);
    assert_eq!(asked, [srej(0, Final::Final), srej(1, Final::NotFinal)]);
    let (link, asked) = polled(link, &mut ctx, 3);
    assert_eq!(asked, [srej(0, Final::Final)]);
    let (_, asked) = polled(link, &mut ctx, 5);
    assert_eq!(asked, [srej(4, Final::NotFinal), srej(0, Final::Final)]);
}

#[test]
fn a_poll_is_answered_with_one_srej_that_lists_every_missing_frame_in_the_multiframe_form() {
    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_MULTIFRAME_128, 32);
    let (link, asked) = hears_all_but(link, &mut ctx, &[0, 2, 4]);
    let srej = |nr, f, list| (SupervisoryKind::Srej, nr, f, list);
    assert_eq!(asked, [srej(1, Final::Final, vec![]), srej(3, Final::NotFinal, vec![])]);
    let (_, asked) = polled(link, &mut ctx, 6);
    assert_eq!(asked, [srej(1, Final::Final, vec![0x06, 0x0A])]);

    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_MULTIFRAME_8, 4);
    let (link, _) = hears_all_but(link, &mut ctx, &[1]);
    let (_, asked) = polled(link, &mut ctx, 3);
    assert_eq!(asked, [srej(0, Final::Final, vec![0x40])]);
}

#[test]
fn an_enquiry_heard_while_a_frame_is_missing_is_answered_with_srej() {
    let nr = Seq::zero(Modulus::Mod128);
    let enquiry = Frame::command_s(local(), remote(), SupervisoryKind::Rr, nr, Poll::Poll);
    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_MULTIFRAME_128, 32);
    let (link, _) = hears_all_but(link, &mut ctx, &[0, 2]);
    let (_, sent) = hears(link, &mut ctx, vec![enquiry]);
    assert_eq!(asked_for(&sent), [(SupervisoryKind::Srej, 1, Final::Final, vec![])]);
}

#[test]
fn a_poll_with_nothing_missing_is_answered_rr_on_a_selective_reject_link() {
    for hdlc in [SREJ_MULTIFRAME_128, SREJ_128] {
        let mut ctx = station();
        let link = calling(&mut ctx, hdlc, 32);
        let (link, asked) = polled(link, &mut ctx, 0);
        assert_eq!(asked, [(SupervisoryKind::Rr, 1, Final::Final, vec![])], "{hdlc:02X?}");
        let (link, _) = hears_all_but(link, &mut ctx, &[2]);
        let (_, asked) = polled(link, &mut ctx, 1);
        assert_eq!(asked, [(SupervisoryKind::Rr, 3, Final::Final, vec![])], "{hdlc:02X?}");
    }
}

#[test]
fn a_poll_while_busy_is_answered_rnr_on_a_selective_reject_link() {
    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_MULTIFRAME_8, 4);
    let (link, _) = hears_all_but(link, &mut ctx, &[0, 1, 2]);
    let (_, asked) = polled(link, &mut ctx, 3);
    assert_eq!(asked, [(SupervisoryKind::Rnr, 4, Final::Final, vec![])]);
}

#[test]
fn a_poll_in_timer_recovery_is_answered_with_srej_while_a_frame_is_missing() {
    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_MULTIFRAME_128, 32);
    let text = Bytes::from_static(b"ours");
    let (link, _) = link.handle(&mut ctx, Event::DataRequest(Pid::NoLayer3, text));
    let (link, _) = link.handle(&mut ctx, Event::T1Expired);
    let (link, asked) = hears_all_but(link, &mut ctx, &[0, 2]);
    assert_eq!(asked, [(SupervisoryKind::Srej, 1, Final::Final, vec![])]);
    let (link, asked) = polled(link, &mut ctx, 4);
    assert_eq!(asked, [(SupervisoryKind::Srej, 1, Final::Final, vec![0x06])]);
    assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
}

#[test]
fn a_poll_in_the_frame_that_draws_a_rej_is_answered_with_it_and_one_heard_once_it_has_gone_with_rr()
{
    for hdlc in [SREJ_MULTIFRAME_128, SREJ_128] {
        let mut ctx = station();
        let link = calling(&mut ctx, hdlc, 32);
        let rej = (SupervisoryKind::Rej, 1, Final::Final, vec![]);
        let rr = (SupervisoryKind::Rr, 1, Final::Final, vec![]);
        let (link, _) = hears_all_but(link, &mut ctx, &[0]);
        let (link, asked) = polled(link, &mut ctx, 10);
        assert_eq!(asked, [rej], "{hdlc:02X?}");
        let (link, asked) = hears_all_but(link, &mut ctx, &[12]);
        assert_eq!(asked, [], "{hdlc:02X?}");
        let (link, asked) = polled(link, &mut ctx, 13);
        assert_eq!(asked, [rr], "{hdlc:02X?}");

        let (link, asked) = hears_all_but(link, &mut ctx, &[1]);
        assert_eq!(asked, [], "{hdlc:02X?}");
        let (_, asked) = hears_all_but(link, &mut ctx, &[15]);
        assert_eq!(asked, [(SupervisoryKind::Srej, 14, Final::NotFinal, vec![])], "{hdlc:02X?}");
    }
}

#[test]
fn in_rej_mode_a_polled_frame_out_of_sequence_draws_one_rej_with_f_set() {
    for (call, vr) in [(Unnumbered::Sabm, 2), (Unnumbered::Sabme, 4)] {
        let mut ctx = station();
        let link = up_by(&mut ctx, call);
        let (link, _) = hears_all_but(link, &mut ctx, &[0]);
        let (link, asked) = polled(link, &mut ctx, 2);
        assert_eq!(asked, [(SupervisoryKind::Rej, 1, Final::Final, vec![])], "{call:?}");
        let (link, asked) = polled(link, &mut ctx, 3);
        assert_eq!(asked, [(SupervisoryKind::Rr, 1, Final::Final, vec![])], "{call:?}");
        let (_, asked) = polled(link, &mut ctx, 1);
        assert_eq!(asked, [(SupervisoryKind::Rr, vr, Final::Final, vec![])], "{call:?}");
    }
}

#[test]
fn a_wide_gap_draws_srej_and_no_rej_while_a_selectively_rejected_frame_is_missing() {
    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_MULTIFRAME_128, 32);
    let (link, asked) = hears_all_but(link, &mut ctx, &[0, 2]);
    assert_eq!(asked, [(SupervisoryKind::Srej, 1, Final::Final, vec![])]);
    let (_, asked) = hears_all_but(link, &mut ctx, &[13]);
    let list = vec![8, 10, 12, 14, 16, 18, 20, 22, 24];
    assert_eq!(asked, [(SupervisoryKind::Srej, 3, Final::NotFinal, list)]);
}

#[test]
fn a_wide_gap_draws_rej_once_every_selectively_rejected_frame_has_arrived() {
    for hdlc in [SREJ_MULTIFRAME_128, SREJ_128] {
        let mut ctx = station();
        let link = calling(&mut ctx, hdlc, 32);
        let (link, asked) = hears_all_but(link, &mut ctx, &[0, 2, 1]);
        assert_eq!(asked, [(SupervisoryKind::Srej, 1, Final::Final, vec![])], "{hdlc:02X?}");
        let (_, asked) = hears_all_but(link, &mut ctx, &[13]);
        assert_eq!(asked, [(SupervisoryKind::Rej, 3, Final::NotFinal, vec![])], "{hdlc:02X?}");
    }
}

#[test]
fn a_frame_a_poll_was_answered_with_srej_for_holds_back_the_rej_for_a_wide_gap() {
    let mut ctx = station();
    let link = calling(&mut ctx, SREJ_128, 32);
    let (link, asked) = hears_all_but(link, &mut ctx, &[0, 10, 1]);
    assert_eq!(asked, [(SupervisoryKind::Rej, 1, Final::NotFinal, vec![])]);
    let (link, asked) = polled(link, &mut ctx, 11);
    assert_eq!(asked, [(SupervisoryKind::Srej, 2, Final::Final, vec![])]);
    let (_, asked) = hears_all_but(link, &mut ctx, &[21]);
    let srej = |nr| (SupervisoryKind::Srej, nr, Final::NotFinal, vec![]);
    assert_eq!(asked, (12..21).map(srej).collect::<Vec<_>>());
}

fn indications_of(ns: u8, link: Link, ctx: &mut LinkContext) -> Vec<Indication> {
    let frame = peers_i(ctx.modulus(), ns);
    let (_, effects) = link.handle(ctx, Event::FrameReceived(frame));
    effects.indications
}

#[test]
fn a_frame_within_the_peers_window_that_a_lagging_session_leaves_no_room_for_is_no_error() {
    for (hdlc, window, last) in [
        (SREJ_MULTIFRAME_128, 32, 32),
        (REJ_128, 32, 32),
        (SREJ_MULTIFRAME_8, 4, 4),
        ([0x82, 0xA4, 0x02], 4, 4),
    ] {
        let mut ctx = station();
        let link = calling(&mut ctx, hdlc, window);
        let (link, _) = hears_all_but(link, &mut ctx, &[0, 2, 3]);
        assert_eq!(indications_of(last, link, &mut ctx), [], "{hdlc:02X?}");
    }
}

const REJ_8: [u8; 3] = [0x82, 0xA4, 0x02];
const SREJ_8: [u8; 3] = [0x84, 0xA4, 0x02];

fn enquires(link: Link, ctx: &mut LinkContext) -> Link {
    let text = Bytes::from_static(b"ours");
    let (link, _) = link.handle(ctx, Event::DataRequest(Pid::NoLayer3, text));
    let (link, _) = link.handle(ctx, Event::T1Expired);
    assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
    link
}

const STATES: [fn(Link, &mut LinkContext) -> Link; 2] = [|link, _| link, enquires];

fn at_a_vr_of_5(ctx: &mut LinkContext, hdlc: [u8; 3], window: u8) -> Link {
    let link = calling(ctx, hdlc, window);
    hears_and_reads(link, ctx, &[0, 1, 2, 3, 4])
}

const OUTSIDE_AT_A_VR_OF_5: [([u8; 3], u8, [u8; 4]); 9] = [
    (REJ_8, 3, [4, 2, 0, 1]),
    (SREJ_8, 3, [4, 2, 0, 1]),
    (SREJ_MULTIFRAME_8, 3, [4, 2, 0, 1]),
    (REJ_8, 4, [4, 1, 1, 2]),
    (SREJ_8, 4, [4, 1, 1, 2]),
    (SREJ_MULTIFRAME_8, 4, [4, 1, 1, 2]),
    (REJ_128, 32, [4, 101, 37, 38]),
    (SREJ_128, 32, [4, 101, 37, 38]),
    (SREJ_MULTIFRAME_128, 32, [4, 101, 37, 38]),
];

fn asks_for_5(hdlc: [u8; 3]) -> Asked {
    match hdlc {
        REJ_8 | REJ_128 => (SupervisoryKind::Rej, 5, Final::NotFinal, vec![]),
        _ => (SupervisoryKind::Srej, 5, Final::Final, vec![]),
    }
}

#[test]
fn an_unpolled_frame_outside_the_window_draws_nothing_and_begins_no_reject_exception() {
    for in_state in STATES {
        for (hdlc, window, outside) in OUTSIDE_AT_A_VR_OF_5 {
            for ns in outside {
                let mut ctx = station();
                let link = at_a_vr_of_5(&mut ctx, hdlc, window);
                let link = in_state(link, &mut ctx);
                let case = format!("{link} {hdlc:02X?} k={window} N(S)={ns}");
                let frame = peers_i(ctx.modulus(), ns);
                let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(frame));
                assert_eq!(effects.transmit, [], "{case}");
                assert_eq!(effects.indications, [], "{case}");
                let (mut link, asked) = hears_all_but(link, &mut ctx, &[6]);
                assert_eq!(asked, [asks_for_5(hdlc)], "{case}");
                assert_eq!(taken(&mut link, &ctx), [], "{case}");
            }
        }
    }
}

#[test]
fn a_polled_frame_outside_the_window_draws_one_rr_with_f_set_and_begins_no_reject_exception() {
    for in_state in STATES {
        for (hdlc, window, outside) in OUTSIDE_AT_A_VR_OF_5 {
            for ns in outside {
                let mut ctx = station();
                let link = at_a_vr_of_5(&mut ctx, hdlc, window);
                let link = in_state(link, &mut ctx);
                let case = format!("{link} {hdlc:02X?} k={window} N(S)={ns}");
                let (link, asked) = polled(link, &mut ctx, ns);
                assert_eq!(asked, [(SupervisoryKind::Rr, 5, Final::Final, vec![])], "{case}");
                let (mut link, asked) = hears_all_but(link, &mut ctx, &[6]);
                assert_eq!(asked, [asks_for_5(hdlc)], "{case}");
                assert_eq!(taken(&mut link, &ctx), [], "{case}");
            }
        }
    }
}

#[test]
fn a_frame_outside_the_window_leaves_a_standing_reject_exception_as_it_was() {
    for in_state in STATES {
        for (hdlc, window, outside) in OUTSIDE_AT_A_VR_OF_5 {
            for ns in outside {
                let mut ctx = station();
                let link = at_a_vr_of_5(&mut ctx, hdlc, window);
                let link = in_state(link, &mut ctx);
                let case = format!("{link} {hdlc:02X?} k={window} N(S)={ns}");
                let (link, asked) = hears_all_but(link, &mut ctx, &[6]);
                assert_eq!(asked, [asks_for_5(hdlc)], "{case}");
                let (link, asked) = hears_all_but(link, &mut ctx, &[ns]);
                assert_eq!(asked, [], "{case}");
                let (link, asked) = polled(link, &mut ctx, ns);
                assert_eq!(asked, [(SupervisoryKind::Rr, 5, Final::Final, vec![])], "{case}");
                let (mut link, asked) = hears_all_but(link, &mut ctx, &[5]);
                assert_eq!(asked, [], "{case}");
                assert_eq!(taken(&mut link, &ctx), [5, 6], "{case}");
            }
        }
    }
}

#[test]
fn a_frame_outside_the_window_of_a_busy_station_draws_rnr_with_f_set_only_when_polled() {
    for in_state in STATES {
        for (hdlc, window, vr, outside) in [
            (REJ_8, 4, 4, [3, 0, 0, 1]),
            (SREJ_8, 4, 4, [3, 0, 0, 1]),
            (SREJ_MULTIFRAME_8, 3, 3, [2, 0, 6, 7]),
            (REJ_128, 32, 32, [31, 0, 64, 65]),
            (SREJ_MULTIFRAME_128, 32, 32, [31, 0, 64, 65]),
        ] {
            for ns in outside {
                let mut ctx = station();
                let link = calling(&mut ctx, hdlc, window);
                let link = in_state(link, &mut ctx);
                let case = format!("{link} {hdlc:02X?} k={window} N(S)={ns}");
                let unread: Vec<u8> = (0..window).collect();
                let (link, asked) = hears_all_but(link, &mut ctx, &unread);
                assert_eq!(asked, [], "{case}");
                let (link, asked) = hears_all_but(link, &mut ctx, &[ns]);
                assert_eq!(asked, [], "{case}");
                let (mut link, asked) = polled(link, &mut ctx, ns);
                assert_eq!(asked, [(SupervisoryKind::Rnr, vr, Final::Final, vec![])], "{case}");
                assert_eq!(taken(&mut link, &ctx), unread, "{case}");
            }
        }
    }
}

#[test]
fn the_last_frame_inside_the_window_is_out_of_sequence_and_asked_for_in_each_reject_mode() {
    let rej = (SupervisoryKind::Rej, 5, Final::NotFinal, vec![]);
    let srej = (SupervisoryKind::Srej, 5, Final::Final, vec![]);
    for in_state in STATES {
        for (hdlc, window, last, expected) in [
            (REJ_8, 3, 7, &rej),
            (REJ_8, 4, 0, &rej),
            (REJ_128, 32, 36, &rej),
            (SREJ_8, 2, 6, &srej),
            (SREJ_MULTIFRAME_8, 2, 6, &srej),
            (SREJ_128, 32, 36, &rej),
            (SREJ_MULTIFRAME_128, 32, 36, &rej),
            (SREJ_MULTIFRAME_128, 4, 8, &rej),
        ] {
            let mut ctx = station();
            let link = at_a_vr_of_5(&mut ctx, hdlc, window);
            let link = in_state(link, &mut ctx);
            let case = format!("{link} {hdlc:02X?} k={window}");
            let (_, asked) = hears_all_but(link, &mut ctx, &[last]);
            assert_eq!(asked, std::slice::from_ref(expected), "{case}");
        }
    }
}

#[test]
fn at_a_window_of_7_modulo_8_the_copy_one_behind_vr_alone_draws_nothing_and_the_rest_draw_rej() {
    for in_state in STATES {
        for hdlc in [REJ_8, SREJ_8, SREJ_MULTIFRAME_8] {
            for ns in [6, 7, 0, 1, 2, 3] {
                let mut ctx = station();
                let link = at_a_vr_of_5(&mut ctx, hdlc, 7);
                let link = in_state(link, &mut ctx);
                let case = format!("{link} {hdlc:02X?} N(S)={ns}");
                let (link, asked) = hears_all_but(link, &mut ctx, &[4]);
                assert_eq!(asked, [], "{case}");
                let (_, asked) = hears_all_but(link, &mut ctx, &[ns]);
                let rej = (SupervisoryKind::Rej, 5, Final::NotFinal, vec![]);
                assert_eq!(asked, [rej], "{case}");
            }
        }
    }
}

#[test]
fn the_nr_of_a_frame_outside_the_window_is_taken() {
    let mut ctx = station();
    let link = sending(&mut ctx, Unnumbered::Sabm, 2);
    let seq = |value| Seq::new(value, Modulus::Mod8).unwrap();
    let text = Bytes::from_static(b"copy");
    let copy =
        Frame::command_i(local(), remote(), seq(7), seq(2), Poll::NoPoll, Pid::NoLayer3, text);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(copy));
    assert_eq!(effects.transmit, []);
    assert_eq!(effects.timers, t1_stopped());
    assert_eq!(numbers(&link), (2, 2));
}

const T1: TimerChange = TimerChange::Start(Duration::from_millis(3680));

fn enquiring(ctx: &mut LinkContext, call: Unnumbered, frames: u8) -> Link {
    let link = sending(ctx, call, frames);
    let (link, effects) = link.handle(ctx, Event::T1Expired);
    assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
    assert_eq!(effects.transmit.len(), 1);
    link
}

fn numbers(link: &Link) -> (u8, u8) {
    let up = link.connected().unwrap();
    (up.va().value(), up.vs().value())
}

#[test]
fn in_timer_recovery_an_srej_with_f_set_acknowledges_what_comes_before_it_and_draws_its_frame_alone()
 {
    for (call, modulus, info, again) in [
        (Unnumbered::Sabme, Modulus::Mod128, &[][..], &[1][..]),
        (Unnumbered::Sabme, Modulus::Mod128, &[0x06], &[1, 3]),
        (Unnumbered::Sabm, Modulus::Mod8, &[], &[1]),
        (Unnumbered::Sabm, Modulus::Mod8, &[0x60], &[1, 3]),
    ] {
        let mut ctx = station();
        let link = enquiring(&mut ctx, call, 4);
        let srej = peers_srej(modulus, 1, Final::Final, info);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(srej));
        assert_eq!(sent_again(&effects.transmit), again, "{modulus:?} {info:02X?}");
        assert_eq!(effects.timers.t1, Some(T1));
        assert_eq!(effects.timers.t3, Some(TimerChange::Stop));
        assert_eq!(effects.indications, []);
        assert_eq!(numbers(&link), (1, 4));
        assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
    }
}

#[test]
fn in_timer_recovery_an_srej_with_f_set_whose_list_cannot_be_read_draws_its_frame_alone() {
    let mut ctx = station();
    let link = enquiring(&mut ctx, Unnumbered::Sabme, 4);
    let srej = peers_srej(Modulus::Mod128, 1, Final::Final, &[0x06, 0x09]);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(srej));
    assert_eq!(sent_again(&effects.transmit), [1]);
    let list = Bytes::from_static(&[0x06, 0x09]);
    assert_eq!(effects.indications, [Indication::SrejListUnreadable { list }]);
    assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
}

#[test]
fn timer_recovery_ends_at_an_srej_with_f_set_only_where_that_acknowledges_everything() {
    let mut ctx = station();
    let link = enquiring(&mut ctx, Unnumbered::Sabme, 4);
    let srej = peers_srej(Modulus::Mod128, 4, Final::Final, &[]);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(srej));
    assert_eq!(effects.transmit, []);
    assert_eq!(effects.timers.t1, Some(TimerChange::Stop));
    assert_eq!(effects.timers.t3, Some(TimerChange::Start(Duration::from_secs(180))));
    assert_eq!(numbers(&link), (4, 4));
    assert!(matches!(link, Link::Connected(_)), "{link}");
}

#[test]
fn in_timer_recovery_an_srej_with_f_clear_acknowledges_nothing_and_leaves_t1_running() {
    let mut ctx = station();
    let link = enquiring(&mut ctx, Unnumbered::Sabme, 4);
    let srej = peers_srej(Modulus::Mod128, 2, Final::NotFinal, &[]);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(srej));
    assert_eq!(sent_again(&effects.transmit), [2]);
    assert_eq!(effects.timers, Timers::NONE);
    assert_eq!(numbers(&link), (0, 4));
    assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
}

#[test]
fn in_timer_recovery_a_rej_with_f_clear_has_frames_sent_again_and_leaves_t1_running() {
    let mut ctx = station();
    let link = enquiring(&mut ctx, Unnumbered::Sabme, 4);
    let nr = Seq::new(1, Modulus::Mod128).unwrap();
    let rej = Frame::response_s(local(), remote(), SupervisoryKind::Rej, nr, Final::NotFinal);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(rej));
    assert_eq!(sent_again(&effects.transmit), [1, 2, 3]);
    assert_eq!(effects.timers, Timers::NONE);
    assert_eq!(numbers(&link), (1, 4));
    assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
}

#[test]
fn a_peer_that_repeats_an_srej_in_timer_recovery_does_not_keep_the_link_from_n2() {
    let mut ctx = station();
    let mut link = enquiring(&mut ctx, Unnumbered::Sabme, 4);
    for _ in 1..10 {
        let srej = peers_srej(Modulus::Mod128, 1, Final::NotFinal, &[]);
        let (heard, effects) = link.handle(&mut ctx, Event::FrameReceived(srej));
        assert_eq!(effects.timers, Timers::NONE);
        link = heard.handle(&mut ctx, Event::T1Expired).0;
        assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
    }
    let (link, _) = link.handle(&mut ctx, Event::T1Expired);
    assert!(matches!(link, Link::Disconnected(_)), "{link}");
}

#[test]
fn a_frame_sent_again_since_the_enquiry_is_not_sent_again_for_the_srej_that_answers_it() {
    let nr = |n| Seq::new(n, Modulus::Mod128).unwrap();
    let srej = |nr, f| peers_srej(Modulus::Mod128, nr, f, &[]);
    let enquiry = || Frame::command_s(remote(), local(), SupervisoryKind::Rr, nr(0), Poll::Poll);
    let mut ctx = station();
    let link = sending(&mut ctx, Unnumbered::Sabme, 5);
    let (link, sent) = hears(link, &mut ctx, vec![srej(1, Final::Final)]);
    assert_eq!(sent_again(&sent), [1]);
    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!(effects.transmit, [enquiry()]);

    let (link, sent) = hears(link, &mut ctx, vec![srej(3, Final::NotFinal)]);
    assert_eq!(sent_again(&sent), [3]);
    let (link, sent) = hears(link, &mut ctx, vec![srej(3, Final::Final)]);
    assert_eq!(sent_again(&sent), Vec::<u8>::new());
    assert_eq!(numbers(&link), (3, 5));

    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!(effects.transmit, [enquiry()]);
    let (_, sent) = hears(link, &mut ctx, vec![srej(3, Final::Final)]);
    assert_eq!(sent_again(&sent), [3]);
}

#[test]
fn in_timer_recovery_a_rej_with_f_set_has_everything_from_its_nr_sent_again_once() {
    for (call, modulus) in [(Unnumbered::Sabm, Modulus::Mod8), (Unnumbered::Sabme, Modulus::Mod128)]
    {
        let mut ctx = station();
        let link = enquiring(&mut ctx, call, 4);
        let nr = Seq::new(1, modulus).unwrap();
        let rej = Frame::response_s(local(), remote(), SupervisoryKind::Rej, nr, Final::Final);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(rej));
        assert_eq!(sent_again(&effects.transmit), [1, 2, 3], "{modulus:?}");
        assert_eq!(effects.timers.t1, Some(T1));
        assert_eq!(numbers(&link), (1, 4));
        assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
    }
}
