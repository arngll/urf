// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::num::NonZeroU16;

use proptest::prelude::*;

use super::{Action, DidaditSession, State};
use crate::mail::protocol::didadit::block::{self, BlockType, Digest, InfoFields};
use crate::mail::protocol::didadit::framing;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Carried,
    Lost,
    Doubled,
    Held,
    Corrupted,
}

fn fate() -> impl Strategy<Value = Fate> {
    prop_oneof![
        3 => Just(Fate::Carried),
        2 => Just(Fate::Lost),
        1 => Just(Fate::Doubled),
        1 => Just(Fate::Held),
        1 => Just(Fate::Corrupted),
    ]
}

fn kind(frame: &[u8]) -> Option<BlockType> {
    let inner = frame.strip_prefix(&[0xC0])?.strip_suffix(&[0xC0])?;
    let wire = framing::decode(inner).ok()?;
    block::Block::decode(&wire).ok().map(|b| b.block_type)
}

fn corrupted(frame: &[u8]) -> Vec<u8> {
    let inner = frame.strip_prefix(&[0xC0]).and_then(|f| f.strip_suffix(&[0xC0])).unwrap();
    let mut wire = framing::decode(inner).unwrap();
    wire[3] ^= 0x01;
    framing::encode(&wire)
}

#[derive(Debug, Default)]
struct Sender {
    asked: Vec<(u32, u32)>,
    sent: usize,
    errors: Vec<String>,
}

#[derive(Debug, Default)]
struct Receiver {
    delivered: Vec<(u32, Vec<u8>)>,
    completed: Vec<(String, Digest)>,
    errors: Vec<String>,
}

struct Link {
    fates: VecDeque<Fate>,
    held: Vec<Vec<u8>>,
}

impl Link {
    fn carry(&mut self, frame: Vec<u8>, to: &mut Vec<u8>) {
        match kind(&frame) {
            Some(BlockType::Data) => {}
            Some(BlockType::Fin) => {
                if self.fates.pop_front() == Some(Fate::Corrupted) {
                    to.extend_from_slice(&corrupted(&frame));
                } else {
                    to.extend_from_slice(&frame);
                }
                return;
            }
            _ => {
                to.extend_from_slice(&frame);
                return;
            }
        }
        match self.fates.pop_front().unwrap_or(Fate::Carried) {
            Fate::Carried => {
                to.extend_from_slice(&frame);
                self.release(to);
            }
            Fate::Lost => {}
            Fate::Doubled => {
                to.extend_from_slice(&frame);
                to.extend_from_slice(&frame);
            }
            Fate::Held => self.held.push(frame),
            Fate::Corrupted => to.extend_from_slice(&corrupted(&frame)),
        }
    }

    fn release(&mut self, to: &mut Vec<u8>) {
        for held in self.held.drain(..) {
            to.extend_from_slice(&held);
        }
    }
}

struct Transfer {
    file: Vec<u8>,
    block_size: u16,
    sender: Sender,
    receiver: Receiver,
    rounds: usize,
    states: (State, State),
}

struct Run {
    tx: DidaditSession,
    rx: DidaditSession,
    link: Link,
    sender: Sender,
    receiver: Receiver,
}

impl Run {
    fn round(&mut self, file: &[u8]) -> bool {
        let mut to_rx = Vec::new();
        let mut to_tx = Vec::new();
        let from_tx = self.tx.drain_actions();
        let from_rx = self.rx.drain_actions();
        if from_tx.is_empty() && from_rx.is_empty() {
            if self.link.held.is_empty() {
                return false;
            }
            self.link.release(&mut to_rx);
        }
        for action in from_tx {
            self.sender_acted(action, file, &mut to_rx);
        }
        for action in from_rx {
            self.receiver_acted(action, &mut to_tx);
        }
        if !to_rx.is_empty() {
            self.rx.receive_bytes(&to_rx);
        }
        if !to_tx.is_empty() {
            self.tx.receive_bytes(&to_tx);
        }
        true
    }

    fn sender_acted(&mut self, action: Action, file: &[u8], to_rx: &mut Vec<u8>) {
        match action {
            Action::Send(frame) => self.link.carry(frame, to_rx),
            Action::NeedData { offset, length } => {
                self.sender.asked.push((offset, length));
                let start = (offset as usize).min(file.len());
                let end = start.saturating_add(length as usize).min(file.len());
                self.tx.provide_data(offset, &file[start..end]);
            }
            Action::SendComplete => self.sender.sent += 1,
            Action::Error(e) => self.sender.errors.push(e),
            other => panic!("the sender acted as a receiver: {other:?}"),
        }
    }

    fn receiver_acted(&mut self, action: Action, to_tx: &mut Vec<u8>) {
        match action {
            Action::Send(frame) => to_tx.extend_from_slice(&frame),
            Action::DeliverData { offset, data } => self.receiver.delivered.push((offset, data)),
            Action::TransferComplete { filename, md5 } => {
                self.receiver.completed.push((filename, md5));
            }
            Action::Error(e) => self.receiver.errors.push(e),
            other => panic!("the receiver acted as a sender: {other:?}"),
        }
    }
}

fn transfer(file: Vec<u8>, block_size: NonZeroU16, fates: Vec<Fate>) -> Transfer {
    let info = InfoFields::for_body("file.bin".into(), &file, None).unwrap();
    let mut run = Run {
        tx: DidaditSession::with_block_size(info, block_size),
        rx: DidaditSession::new_receiver(),
        link: Link { fates: fates.into(), held: Vec::new() },
        sender: Sender::default(),
        receiver: Receiver::default(),
    };
    run.tx.on_connected();
    run.rx.on_connected();
    let mut rounds = 0;
    while rounds < 100_000 {
        rounds += 1;
        if !run.round(&file) {
            break;
        }
    }
    Transfer {
        file,
        block_size: block_size.get(),
        states: (run.tx.state(), run.rx.state()),
        sender: run.sender,
        receiver: run.receiver,
        rounds,
    }
}

fn assert_model(t: &Transfer) {
    let size = u32::try_from(t.file.len()).unwrap();
    assert!(t.rounds < 100_000, "the transfer never settled");
    assert_eq!(t.sender.errors, Vec::<String>::new());
    assert_eq!(t.receiver.errors, Vec::<String>::new());
    for &(offset, length) in &t.sender.asked {
        assert!(length > 0 && length <= u32::from(t.block_size), "asked {offset}+{length}");
        assert!(offset.checked_add(length).is_some_and(|end| end <= size), "asked {offset}");
    }
    let mut next = 0u32;
    let mut assembled = Vec::new();
    for (offset, data) in &t.receiver.delivered {
        assert_eq!(*offset, next, "data delivered out of order or twice");
        next += u32::try_from(data.len()).unwrap();
        assembled.extend_from_slice(data);
    }
    assert!(
        assembled == t.file,
        "assembled {} bytes of the {} sent",
        assembled.len(),
        t.file.len()
    );
    assert_eq!(t.receiver.completed, vec![("file.bin".to_owned(), Digest::of(&t.file))]);
    assert_eq!(t.sender.sent, 1);
    assert_eq!(t.states, (State::Complete, State::Complete));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_receiver_ends_with_the_senders_bytes_whatever_the_link_loses(
        file in proptest::collection::vec(any::<u8>(), 0..2048),
        block_size in 1u16..=600,
        fates in proptest::collection::vec(fate(), 0..64),
    ) {
        let t = transfer(file, NonZeroU16::new(block_size).unwrap(), fates);
        assert_model(&t);
    }

    #[test]
    fn a_transfer_over_a_perfect_link_takes_each_block_once(
        file in proptest::collection::vec(any::<u8>(), 0..2048),
        block_size in 1u16..=600,
    ) {
        let t = transfer(file, NonZeroU16::new(block_size).unwrap(), Vec::new());
        assert_model(&t);
        let size = u32::try_from(t.file.len()).unwrap();
        let blocks: Vec<(u32, u32)> = (0..size)
            .step_by(usize::from(block_size))
            .map(|offset| (offset, (size - offset).min(u32::from(block_size))))
            .collect();
        prop_assert_eq!(&t.sender.asked, &blocks);
    }

    #[test]
    fn any_bytes_in_any_state_neither_panic_nor_deliver_past_the_announced_size(
        file in proptest::collection::vec(any::<u8>(), 0..512),
        lead in 0usize..6,
        noise in proptest::collection::vec(
            (any::<u32>(), proptest::collection::vec(any::<u8>(), 0..64)),
            0..8,
        ),
    ) {
        let size = u32::try_from(file.len()).unwrap();
        let info = InfoFields::for_body("file.bin".into(), &file, None).unwrap();
        let mut tx = DidaditSession::new_sender(info);
        let mut rx = DidaditSession::new_receiver();
        tx.on_connected();
        for _ in 0..lead {
            let a = tx.drain_actions();
            let b = rx.drain_actions();
            for action in a {
                if let Action::Send(frame) = action {
                    rx.receive_bytes(&frame);
                }
            }
            for action in b {
                if let Action::Send(frame) = action {
                    tx.receive_bytes(&frame);
                }
            }
        }
        for (offset, bytes) in &noise {
            rx.receive_bytes(&framing::encode(&block::encode_data(*offset, bytes).encode()));
            tx.receive_bytes(&framing::encode(&block::encode_req(&[(*offset, 7)]).encode()));
            rx.receive_bytes(bytes);
            rx.receive_bytes(&framing::encode(bytes));
            tx.receive_bytes(bytes);
            tx.receive_bytes(&framing::encode(bytes));
        }
        let announced = lead >= 3;
        for action in rx.drain_actions() {
            if let Action::DeliverData { offset, data } = action
                && announced
            {
                let end = u64::from(offset) + data.len() as u64;
                prop_assert!(end <= u64::from(size));
            }
        }
        for action in tx.drain_actions() {
            if let Action::NeedData { offset, length } = action
                && announced
            {
                prop_assert!(u64::from(offset) + u64::from(length) <= u64::from(size));
            }
        }
    }
}
