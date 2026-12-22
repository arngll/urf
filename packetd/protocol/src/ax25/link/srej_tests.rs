// SPDX-License-Identifier: ISC

use std::num::NonZeroU32;

use bytes::Bytes;
use urf_protocol::ax25::{ControlField, Final, Modulus, Pid, Poll, Seq, SupervisoryKind};

use super::super::frame::{Frame, Unnumbered};
use super::super::state::{Disconnected, Indication, LinkContext, NegotiatedParams};
use super::{Event, Link};
use crate::tests::fixtures::{local, remote, remote_to_local};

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
