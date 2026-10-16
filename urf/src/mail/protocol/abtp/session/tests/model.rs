// SPDX-License-Identifier: ISC

use std::collections::VecDeque;

use proptest::prelude::*;

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Carried,
    Lost,
    Doubled,
    Held,
}

fn fate() -> impl Strategy<Value = Fate> {
    prop_oneof![
        3 => Just(Fate::Carried),
        2 => Just(Fate::Lost),
        1 => Just(Fate::Doubled),
        1 => Just(Fate::Held),
    ]
}

struct Link {
    fates: VecDeque<Fate>,
    held: Vec<Vec<u8>>,
}

impl Link {
    fn new(fates: Vec<Fate>) -> Self {
        Self { fates: fates.into(), held: Vec::new() }
    }

    fn carry(&mut self, frame: Vec<u8>, to: &mut VecDeque<Vec<u8>>) {
        match self.fates.pop_front().unwrap_or(Fate::Carried) {
            Fate::Lost => {}
            Fate::Held => self.held.push(frame),
            Fate::Doubled => {
                to.push_back(frame.clone());
                to.push_back(frame);
            }
            Fate::Carried => {
                to.push_back(frame);
                to.extend(self.held.drain(..));
            }
        }
    }

    fn release(&mut self, to: &mut VecDeque<Vec<u8>>) {
        to.extend(self.held.drain(..));
    }
}

#[derive(Debug, Default)]
struct Outcome {
    requested: Vec<Transfer>,
    delivered: Vec<u8>,
    completed: Vec<u32>,
    acknowledged: Vec<u32>,
    sent_crc: Option<u32>,
    states: Option<(State, State)>,
    rounds: usize,
    timeouts: usize,
}

fn transfer(pieces: &[Vec<u8>], fates: Vec<Fate>, back: Vec<Fate>) -> (Transfer, Outcome) {
    let key = Key::from([0x5A; 32]);
    let data = pieces.concat();
    let announced = Transfer {
        transfer_type: TransferType::Mail,
        direction: Direction::Push,
        filename: "mail".into(),
        total_size: data.len() as u64,
        crc32: crc32fast::hash(&data),
        compressed: false,
    };
    let mut tx = AbtpSession::new(&key);
    let mut rx = AbtpSession::new(&key);
    let mut out = Outcome::default();
    tx.send_init(&announced).unwrap();
    tx.begin_send(announced.clone()).unwrap();
    for (i, piece) in pieces.iter().enumerate() {
        let sent = tx.send_data(piece, i + 1 == pieces.len()).unwrap();
        out.sent_crc = sent.crc32.or(out.sent_crc);
    }
    let mut ahead = Link::new(fates);
    let mut behind = Link::new(back);
    let mut to_rx = VecDeque::new();
    let mut to_tx = VecDeque::new();
    while out.rounds < 10_000 {
        out.rounds += 1;
        for action in tx.drain_actions() {
            match action {
                Action::SendFrame(frame) => ahead.carry(frame, &mut to_rx),
                Action::Acknowledged { crc32 } => out.acknowledged.push(crc32),
                other => panic!("the sender was told {other:?}"),
            }
        }
        if to_rx.is_empty() && to_tx.is_empty() {
            if !ahead.held.is_empty() || !behind.held.is_empty() {
                ahead.release(&mut to_rx);
                behind.release(&mut to_tx);
            } else if out.acknowledged.is_empty() {
                out.timeouts += 1;
                tx.on_timeout();
                continue;
            } else {
                break;
            }
        }
        if let Some(frame) = to_rx.pop_front() {
            rx.receive_frame(&frame).unwrap();
            let mut heard = rx.drain_actions();
            while !heard.is_empty() {
                for action in heard {
                    match action {
                        Action::TransferRequested(requested) => {
                            out.requested.push(requested.clone());
                            rx.begin_receive(requested).unwrap();
                        }
                        Action::DeliverPayload(payload) => out.delivered.extend(payload),
                        Action::TransferComplete { crc32 } => {
                            out.completed.push(crc32);
                            rx.acknowledge(crc32).unwrap();
                        }
                        Action::SendFrame(frame) => behind.carry(frame, &mut to_tx),
                        other => panic!("the receiver was told {other:?}"),
                    }
                }
                heard = rx.drain_actions();
            }
        }
        while let Some(frame) = to_tx.pop_front() {
            tx.receive_frame(&frame).unwrap();
        }
    }
    out.states = Some((tx.state(), rx.state()));
    (announced, out)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_receiver_ends_with_the_senders_bytes_and_crc_whatever_the_link_loses(
        pieces in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..24), 1..=400),
        fates in proptest::collection::vec(fate(), 0..400),
        back in proptest::collection::vec(fate(), 0..16),
    ) {
        let (announced, out) = transfer(&pieces, fates, back);
        let data = pieces.concat();
        let crc = crc32fast::hash(&data);
        prop_assert!(out.rounds < 10_000, "the transfer never settled");
        prop_assert_eq!(out.requested, vec![announced]);
        prop_assert!(out.delivered == data, "delivered {} bytes of {}", out.delivered.len(), data.len());
        prop_assert_eq!(out.sent_crc, Some(crc));
        prop_assert_eq!(out.completed, vec![crc]);
        prop_assert_eq!(out.acknowledged, vec![crc]);
        prop_assert_eq!(out.states, Some((State::Ready, State::Ready)));
    }

    #[test]
    fn a_transfer_over_a_perfect_link_never_waits_for_the_timer(
        pieces in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..24), 1..=400),
    ) {
        let (_, out) = transfer(&pieces, Vec::new(), Vec::new());
        prop_assert_eq!(out.timeouts, 0);
        prop_assert_eq!(out.acknowledged, vec![crc32fast::hash(&pieces.concat())]);
    }

    #[test]
    fn frames_under_another_key_or_corrupted_are_refused_and_change_nothing(
        pieces in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..24), 1..8),
        flip in any::<prop::sample::Index>(),
        bit in 0u8..8,
    ) {
        let key = Key::from([0x5A; 32]);
        let mut tx = AbtpSession::new(&key);
        let mut rx = AbtpSession::new(&key);
        let mut stranger = AbtpSession::new(&Key::from([0xA5; 32]));
        tx.begin_send(Transfer::default()).unwrap();
        stranger.begin_send(Transfer::default()).unwrap();
        rx.begin_receive(Transfer::default()).unwrap();
        for (i, piece) in pieces.iter().enumerate() {
            tx.send_data(piece, i + 1 == pieces.len()).unwrap();
            stranger.send_data(piece, i + 1 == pieces.len()).unwrap();
        }
        let frames = |s: &mut AbtpSession| -> Vec<Vec<u8>> {
            s.drain_actions()
                .into_iter()
                .map(|a| match a {
                    Action::SendFrame(f) => f,
                    other => panic!("{other:?}"),
                })
                .collect()
        };
        for frame in frames(&mut stranger) {
            prop_assert!(rx.receive_frame(&frame).is_err());
        }
        let mut genuine = frames(&mut tx);
        let i = flip.index(genuine.len());
        let at = flip.index(genuine[i].len());
        genuine[i][at] ^= 1 << bit;
        prop_assert!(rx.receive_frame(&genuine[i]).is_err());
        prop_assert_eq!(rx.drain_actions(), Vec::new());
        prop_assert_eq!(rx.state(), State::Receiving);
    }
}
