// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::*;
use crate::wire::calls::{Ax25, Rose};
use crate::wire::{Bounded, ax25};

fn data(data: &'static [u8]) -> AttachRequest<Ax25> {
    AttachRequest::Data(Bytes::from_static(data))
}

fn wrote(log: &mut Log<Ax25>, data: &'static [u8]) {
    log.wrote(Packet::Data(Bytes::from_static(data)));
}

fn paclen(n: u32) -> ax25::Setting {
    ax25::Setting::Paclen(Bounded::new(n).unwrap())
}

#[test]
fn what_packetd_had_not_accepted_is_sent_again_in_order() {
    let mut log = Log::<Ax25>::default();
    wrote(&mut log, b"one");
    wrote(&mut log, b"two");
    log.asked(Control::Set(paclen(64)), None);
    wrote(&mut log, b"three");
    let again = [AttachRequest::Control(Control::Set(paclen(64))), data(b"three")];
    assert_eq!(log.resume(6), again);
    assert_eq!(log.resume(6), again);
}

#[test]
fn a_request_whose_answer_was_lost_is_made_again_though_what_follows_it_was_accepted() {
    let mut log = Log::<Ax25>::default();
    log.asked(Control::Get(ax25::OptionName::Window), None);
    wrote(&mut log, b"one");
    assert_eq!(log.resume(3), [AttachRequest::Control(Control::Get(ax25::OptionName::Window))]);
}

#[test]
fn an_answer_says_everything_written_before_it_was_accepted() {
    let mut log = Log::<Ax25>::default();
    let (asker, mut answer) = oneshot::channel();
    wrote(&mut log, b"one");
    log.asked(Control::Set(paclen(64)), Some(asker));
    wrote(&mut log, b"two");
    log.answered(Response::Option(paclen(60)));
    assert_eq!(answer.try_recv().unwrap(), Ok(paclen(60)));
    assert_eq!(log.resume(3), [data(b"two")]);
}

#[test]
fn a_refusal_is_the_answer_to_the_first_request_unanswered() {
    let mut log = Log::<Ax25>::default();
    let ((first, mut refused), (second, mut waiting)) = (oneshot::channel(), oneshot::channel());
    log.asked(Control::Set(paclen(64)), Some(first));
    log.asked(Control::Get(ax25::OptionName::N2), Some(second));
    log.answered(Response::Refused(OptionRefused::NotLive));
    assert_eq!(refused.try_recv().unwrap(), Err(OptionRefused::NotLive));
    assert_eq!(waiting.try_recv(), Err(oneshot::error::TryRecvError::Empty));
}

#[test]
fn a_request_that_marks_the_place_follows_every_four_kilobytes() {
    let mut log = Log::<Ax25>::default();
    let half = Bytes::from(vec![0; MARKED_EVERY / 2]);
    let mark = AttachRequest::Control(Control::Get(ax25::OptionName::Paclen));
    assert_eq!(log.wrote(Packet::Data(half.clone())), [AttachRequest::Data(half.clone())]);
    assert_eq!(log.wrote(Packet::Data(half.clone())), [AttachRequest::Data(half.clone()), mark]);
    assert_eq!(log.wrote(Packet::Data(half.clone())), [AttachRequest::Data(half)]);
}

#[test]
fn there_is_room_until_what_is_kept_reaches_the_most_and_again_once_it_is_accepted() {
    let mut log = Log::<Ax25>::default();
    let mut written = 0;
    while log.has_room() {
        log.wrote(Packet::Data(Bytes::from_static(&[0; 1024])));
        written += 1024;
    }
    assert_eq!(written, MOST_KEPT);
    log.answered(Response::Option(paclen(256)));
    assert!(log.has_room());
}

#[test]
fn an_abandoned_log_holds_only_what_ends_the_circuit() {
    let mut log = Log::<Ax25>::default();
    wrote(&mut log, b"one");
    log.abandon(Control::Abort(None));
    assert_eq!(log.resume(0), [AttachRequest::Control(Control::Abort(None))]);
}

#[test]
fn qualified_data_is_counted_and_sent_again_as_it_was() {
    let mut log = Log::<Rose>::default();
    log.wrote(Packet::Qualified(Bytes::from_static(b"one")));
    log.wrote(Packet::Qualified(Bytes::from_static(b"two")));
    assert_eq!(log.resume(3), [AttachRequest::Qualified(Bytes::from_static(b"two"))]);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn every_packet_is_accepted_once_and_in_order_wherever_the_stream_is_lost(
        lengths in prop::collection::vec(1usize..3000, 1..40),
        losses in prop::collection::vec((0usize..60, any::<bool>()), 0..20),
    ) {
        let written: Vec<Bytes> = lengths
            .iter()
            .enumerate()
            .map(|(at, &n)| Bytes::from(vec![u8::try_from(at).unwrap(); n]))
            .collect();
        let mut log = Log::<Ax25>::default();
        let mut line: VecDeque<_> = VecDeque::new();
        let (mut accepted, mut bytes) = (Vec::new(), 0);
        let mut unwritten = written.iter();
        let mut losses = losses.into_iter();
        loop {
            let loss = losses.next();
            let (read, heard) = loss.unwrap_or((usize::MAX, true));
            for _ in 0..read {
                if line.is_empty() {
                    let Some(packet) = unwritten.next() else { break };
                    line.extend(log.wrote(Packet::Data(packet.clone())));
                }
                match line.pop_front() {
                    Some(AttachRequest::Data(data)) => {
                        bytes += data.len() as u64;
                        accepted.push(data);
                    }
                    Some(_) if heard => log.answered(Response::Option(paclen(256))),
                    Some(_) | None => {}
                }
            }
            if loss.is_none() {
                break;
            }
            line = log.resume(bytes);
        }
        prop_assert_eq!(accepted, written);
    }
}
