// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::num::NonZeroU16;

use bstr::BString;
use proptest::prelude::*;

use super::{Action, DidaditSession, State};
use crate::didadit::block::{self, BlockType, InfoFields};

const LARGEST: usize = 2048;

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
    ]
}

fn block_of(frame: &[u8]) -> Option<block::Block> {
    let inner = frame.strip_prefix(&[0xC0])?.strip_suffix(&[0xC0])?;
    let wire = urf::kiss::unescaped(inner);
    block::Block::decode(&wire).ok()
}

fn kind(frame: &[u8]) -> Option<BlockType> {
    block_of(frame).map(|b| b.block_type)
}

fn corrupted(frame: &[u8]) -> Vec<u8> {
    let inner = frame.strip_prefix(&[0xC0]).and_then(|f| f.strip_suffix(&[0xC0])).unwrap();
    let mut wire = urf::kiss::unescaped(inner);
    wire[3] ^= 0x01;
    urf::kiss::fended(&wire)
}

fn data_span(frame: &[u8]) -> Option<(u32, u32)> {
    let block = block_of(frame)?;
    if block.block_type != BlockType::Data {
        return None;
    }
    let (offset, data) = block::decode_data(&block.payload).ok()?;
    Some((offset, u32::try_from(data.len()).ok()?))
}

#[derive(Debug, Default)]
struct Sender {
    blocks: Vec<(u32, u32)>,
    sent: usize,
    errors: Vec<BString>,
}

#[derive(Debug, Default)]
struct Receiver {
    stored: Vec<(BString, Vec<u8>)>,
    completed: usize,
    errors: Vec<BString>,
}

struct Link {
    fates: VecDeque<Fate>,
    held: Vec<Vec<u8>>,
    corrupted: bool,
}

impl Link {
    fn carry(&mut self, frame: Vec<u8>, to: &mut Vec<u8>) {
        match kind(&frame) {
            Some(BlockType::Data) => {}
            Some(BlockType::Fin) => {
                if self.fates.pop_front() == Some(Fate::Corrupted) {
                    self.corrupted = true;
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
            Fate::Corrupted => {
                self.corrupted = true;
                to.extend_from_slice(&corrupted(&frame));
            }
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
    corrupted: bool,
}

struct Run {
    tx: DidaditSession,
    rx: DidaditSession,
    link: Link,
    sender: Sender,
    receiver: Receiver,
}

impl Run {
    fn round(&mut self) -> bool {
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
            self.sender_acted(action, &mut to_rx);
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

    fn sender_acted(&mut self, action: Action, to_rx: &mut Vec<u8>) {
        match action {
            Action::Send(frame) => {
                self.sender.blocks.extend(data_span(&frame));
                self.link.carry(frame, to_rx);
            }
            Action::Complete => self.sender.sent += 1,
            Action::Error(e) => self.sender.errors.push(e),
            other => panic!("the sender acted as a receiver: {other:?}"),
        }
    }

    fn receiver_acted(&mut self, action: Action, to_tx: &mut Vec<u8>) {
        match action {
            Action::Send(frame) => to_tx.extend_from_slice(&frame),
            Action::Store { filename, body } => {
                self.receiver.stored.push((filename, body));
                self.rx.stored();
            }
            Action::Complete => self.receiver.completed += 1,
            Action::Error(e) => self.receiver.errors.push(e),
        }
    }
}

fn transfer(file: Vec<u8>, block_size: NonZeroU16, fates: Vec<Fate>) -> Transfer {
    let info = InfoFields::for_body("file.bin".into(), &file, None).unwrap();
    let mut run = Run {
        tx: DidaditSession::with_block_size(info, file.clone(), block_size),
        rx: DidaditSession::new_receiver(LARGEST),
        link: Link { fates: fates.into(), held: Vec::new(), corrupted: false },
        sender: Sender::default(),
        receiver: Receiver::default(),
    };
    run.tx.on_connected();
    run.rx.on_connected();
    let mut rounds = 0;
    while rounds < 100_000 {
        rounds += 1;
        if !run.round() {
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
        corrupted: run.link.corrupted,
    }
}

fn assert_refused(t: &Transfer) {
    assert!(t.rounds < 100_000, "the transfer never settled");
    assert_eq!(t.receiver.stored, vec![]);
    assert_eq!((t.receiver.completed, t.sender.sent), (0, 0));
    let [why] = &t.receiver.errors[..] else { panic!("{:?}", t.receiver.errors) };
    assert!(why.starts_with(b"bad block: CRC-16 mismatch: "), "{why:?}");
    assert_eq!(t.sender.errors, [[&b"remote error: "[..], why].concat()]);
    assert_eq!(t.states, (State::Failed, State::Failed));
}

fn assert_model(t: &Transfer) {
    let size = u32::try_from(t.file.len()).unwrap();
    assert!(t.rounds < 100_000, "the transfer never settled");
    assert_eq!(t.sender.errors, Vec::<BString>::new());
    assert_eq!(t.receiver.errors, Vec::<BString>::new());
    for &(offset, length) in &t.sender.blocks {
        assert!(length > 0 && length <= u32::from(t.block_size), "sent {offset}+{length}");
        assert!(offset.checked_add(length).is_some_and(|end| end <= size), "sent {offset}");
    }
    assert_eq!(t.receiver.stored, vec![("file.bin".into(), t.file.clone())]);
    assert_eq!(t.receiver.completed, 1);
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
    fn a_block_that_arrives_damaged_ends_the_transfer_at_both_ends(
        file in proptest::collection::vec(any::<u8>(), 0..2048),
        block_size in 1u16..=600,
        mut fates in proptest::collection::vec(fate(), 0..8),
    ) {
        fates.push(Fate::Corrupted);
        let t = transfer(file, NonZeroU16::new(block_size).unwrap(), fates);
        if t.corrupted {
            assert_refused(&t);
        } else {
            assert_model(&t);
        }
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
        prop_assert_eq!(&t.sender.blocks, &blocks);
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
        let mut tx = DidaditSession::new_sender(info, file.clone());
        let mut rx = DidaditSession::new_receiver(LARGEST);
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
            rx.receive_bytes(&urf::kiss::fended(&block::encode_data(*offset, bytes).encode()));
            tx.receive_bytes(&urf::kiss::fended(&block::encode_req(&[(*offset, 7)]).encode()));
            rx.receive_bytes(bytes);
            rx.receive_bytes(&urf::kiss::fended(bytes));
            tx.receive_bytes(bytes);
            tx.receive_bytes(&urf::kiss::fended(bytes));
        }
        let announced = lead >= 3;
        for action in rx.drain_actions() {
            if let Action::Store { body, .. } = action
                && announced
            {
                prop_assert!(body.len() as u64 <= u64::from(size));
            }
        }
        loop {
            let actions = tx.drain_actions();
            if actions.is_empty() {
                break;
            }
            for action in actions {
                if let Action::Send(frame) = action
                    && let Some((offset, length)) = data_span(&frame)
                    && announced
                {
                    prop_assert!(u64::from(offset) + u64::from(length) <= u64::from(size));
                }
            }
        }
    }
}
