// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::mail::session::TxEntry;
use crate::protocol::abtp::session::{self, AbtpSession};
use crate::types::message;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub from: String,
    pub to: String,
    pub at: String,
    pub bid: String,
    pub subject: String,
    pub msg_type: message::Type,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EnvelopeError {
    #[error("no NUL between the envelope and the body")]
    NoSeparator,
    #[error("envelope: {0}")]
    Header(String),
}

impl Envelope {
    pub fn of(entry: &TxEntry) -> Self {
        Self {
            from: entry.proposal.from.clone(),
            to: entry.proposal.to.clone(),
            at: entry.proposal.at_bbs.clone(),
            bid: entry.proposal.bid.clone(),
            subject: entry.subject.clone(),
            msg_type: entry.proposal.msg_type,
        }
    }

    pub fn encode(&self, body: &[u8]) -> Vec<u8> {
        let header = serde_json::to_vec(self).expect("an envelope is plain strings");
        let mut payload = Vec::with_capacity(header.len() + 1 + body.len());
        payload.extend_from_slice(&header);
        payload.push(0);
        payload.extend_from_slice(body);
        payload
    }

    pub fn decode(payload: &[u8]) -> Result<(Self, &[u8]), EnvelopeError> {
        let separator = payload.iter().position(|&b| b == 0).ok_or(EnvelopeError::NoSeparator)?;
        let envelope = serde_json::from_slice(&payload[..separator])
            .map_err(|e| EnvelopeError::Header(e.to_string()))?;
        Ok((envelope, &payload[separator + 1..]))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Session(#[from] session::Error),
    #[error("the peer acknowledged CRC {acknowledged:#010x}, not the {sent:#010x} it was sent")]
    WrongCrc { sent: u32, acknowledged: u32 },
    #[error("unexpected from the peer: {0}")]
    Unexpected(String),
}

pub mod outbound {
    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Step {
        Send(Vec<u8>),
        MarkForwarded(message::Id),
        Refused { msg_id: message::Id, reason: String },
        Done,
    }

    struct InFlight {
        msg_id: message::Id,
        crc32: u32,
    }

    pub struct Outbound {
        session: AbtpSession,
        queue: VecDeque<TxEntry>,
        in_flight: Option<InFlight>,
    }

    impl Outbound {
        pub fn new(key: [u8; 32], queue: Vec<TxEntry>) -> Self {
            Self { session: AbtpSession::new(key), queue: queue.into(), in_flight: None }
        }

        pub fn start(&mut self) -> Vec<Step> {
            let _ =
                (&self.session, &self.queue, self.in_flight.as_ref().map(|f| (f.msg_id, f.crc32)));
            Vec::new()
        }

        pub fn on_frame(&mut self, frame: &[u8]) -> Result<Vec<Step>, Error> {
            let _ = frame;
            Ok(Vec::new())
        }
    }
}

pub mod inbound {
    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Step {
        Send(Vec<u8>),
        Store { envelope: Envelope, body: Vec<u8> },
    }

    pub struct Inbound {
        session: AbtpSession,
        body: Vec<u8>,
        expected_crc32: u32,
        complete_crc32: Option<u32>,
    }

    impl Inbound {
        pub fn new(key: [u8; 32]) -> Self {
            Self {
                session: AbtpSession::new(key),
                body: Vec::new(),
                expected_crc32: 0,
                complete_crc32: None,
            }
        }

        pub fn on_frame(&mut self, frame: &[u8]) -> Result<Vec<Step>, Error> {
            let _ = (frame, &self.session, &self.body, self.expected_crc32, self.complete_crc32);
            Ok(Vec::new())
        }

        pub fn stored(&mut self, outcome: Result<(), String>) -> Result<Vec<Step>, Error> {
            let _ = outcome;
            Ok(Vec::new())
        }
    }
}

pub use inbound::Inbound;
pub use outbound::Outbound;

#[cfg(test)]
mod tests {
    use super::inbound;
    use super::outbound;
    use super::*;
    use crate::mail::fbb::proposal::{Proposal, ProposalFormat};
    use crate::protocol::abtp::frame::{Direction, Frame, TransferType, flags};
    use crate::protocol::abtp::session::{Action, State, Transfer};
    use jiff::Timestamp;

    const KEY: [u8; 32] = [0xAA; 32];

    fn entry(id: u32, bid: &str, body: &[u8]) -> TxEntry {
        TxEntry {
            proposal: Proposal {
                format: ProposalFormat::Binary,
                msg_type: message::Type::Personal,
                from: "N7LEM".into(),
                to: "VK2DOT".into(),
                at_bbs: "NOAM".into(),
                bid: bid.into(),
                size: body.len(),
                compressed_size: 0,
            },
            msg_id: message::Id(id),
            body: body.to_vec(),
            created: Timestamp::UNIX_EPOCH,
            subject: "Test message".into(),
            compressed_body: None,
        }
    }

    fn envelope() -> Envelope {
        Envelope {
            from: "N7LEM".into(),
            to: "VK2DOT".into(),
            at: "NOAM".into(),
            bid: "12345_N7LEM".into(),
            subject: "Test message".into(),
            msg_type: message::Type::Personal,
        }
    }

    #[test]
    fn the_envelope_is_json_then_nul_then_the_body() {
        let payload = envelope().encode(b"hello world");
        let mut expected = br#"{"from":"N7LEM","to":"VK2DOT","at":"NOAM","bid":"12345_N7LEM","subject":"Test message","msg_type":"P"}"#.to_vec();
        expected.push(0);
        expected.extend_from_slice(b"hello world");
        assert_eq!(payload, expected);
        assert_eq!(Envelope::decode(&payload), Ok((envelope(), &b"hello world"[..])));
    }

    #[test]
    fn an_empty_body_decodes_as_empty() {
        let payload = envelope().encode(b"");
        assert_eq!(Envelope::decode(&payload), Ok((envelope(), &b""[..])));
    }

    #[test]
    fn a_payload_without_a_nul_has_no_envelope() {
        assert_eq!(Envelope::decode(b"no separator here"), Err(EnvelopeError::NoSeparator));
    }

    #[test]
    fn a_header_that_is_not_an_envelope_is_refused() {
        let mut payload = b"not json".to_vec();
        payload.push(0);
        payload.extend_from_slice(b"body");
        assert_eq!(
            Envelope::decode(&payload),
            Err(EnvelopeError::Header("expected ident at line 1 column 2".into()))
        );
    }

    #[test]
    fn the_envelope_of_a_queue_entry() {
        let envelope = Envelope::of(&entry(7, "12345_N7LEM", b"hello world"));
        assert_eq!(envelope, self::envelope());
    }

    fn sends(steps: &[outbound::Step]) -> Vec<Vec<u8>> {
        steps
            .iter()
            .filter_map(|s| match s {
                outbound::Step::Send(f) => Some(f.clone()),
                _ => None,
            })
            .collect()
    }

    fn answers(steps: &[inbound::Step]) -> Vec<Vec<u8>> {
        steps
            .iter()
            .filter_map(|s| match s {
                inbound::Step::Send(f) => Some(f.clone()),
                _ => None,
            })
            .collect()
    }

    type Kept = Vec<(Envelope, Vec<u8>)>;

    fn receive(
        inbound: &mut Inbound,
        frames: &[Vec<u8>],
        stored: Result<(), String>,
    ) -> (Kept, Vec<Vec<u8>>) {
        let mut kept = Vec::new();
        let mut back = Vec::new();
        for frame in frames {
            let steps = inbound.on_frame(frame).unwrap();
            back.extend(answers(&steps));
            for step in steps {
                if let inbound::Step::Store { envelope, body } = step {
                    kept.push((envelope, body));
                    back.extend(answers(&inbound.stored(stored.clone()).unwrap()));
                }
            }
        }
        (kept, back)
    }

    fn reply(outbound: &mut Outbound, frames: &[Vec<u8>]) -> Vec<outbound::Step> {
        let mut steps = Vec::new();
        for frame in frames {
            steps.extend(outbound.on_frame(frame).unwrap());
        }
        steps
    }

    #[test]
    #[ignore]
    fn two_messages_travel_and_each_is_marked_forwarded_when_acknowledged() {
        let mut outbound =
            Outbound::new(KEY, vec![entry(1, "1_N7LEM", b"first"), entry(2, "2_N7LEM", b"second")]);
        let mut inbound = Inbound::new(KEY);

        let first = outbound.start();
        assert_eq!(sends(&first).len(), 2, "INIT and one data frame: {first:?}");
        let (kept, back) = receive(&mut inbound, &sends(&first), Ok(()));
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].0.bid, "1_N7LEM");
        assert_eq!(kept[0].1, b"first");

        let second = reply(&mut outbound, &back);
        assert_eq!(second[0], outbound::Step::MarkForwarded(message::Id(1)));
        assert_eq!(sends(&second).len(), 2);
        let (kept, back) = receive(&mut inbound, &sends(&second), Ok(()));
        assert_eq!(kept[0].1, b"second");

        let end = reply(&mut outbound, &back);
        assert_eq!(end, vec![outbound::Step::MarkForwarded(message::Id(2)), outbound::Step::Done]);
    }

    #[test]
    #[ignore]
    fn an_empty_queue_is_done_at_once() {
        let mut outbound = Outbound::new(KEY, vec![]);
        assert_eq!(outbound.start(), vec![outbound::Step::Done]);
    }

    #[test]
    #[ignore]
    fn a_refused_message_is_not_marked_and_the_next_is_sent() {
        let mut outbound =
            Outbound::new(KEY, vec![entry(1, "1_N7LEM", b"first"), entry(2, "2_N7LEM", b"second")]);
        let mut inbound = Inbound::new(KEY);

        let first = outbound.start();
        let (_, back) = receive(&mut inbound, &sends(&first), Err("no room".into()));

        let second = reply(&mut outbound, &back);
        assert_eq!(
            second[0],
            outbound::Step::Refused { msg_id: message::Id(1), reason: "no room".into() }
        );
        assert!(!second.contains(&outbound::Step::MarkForwarded(message::Id(1))));
        assert_eq!(sends(&second).len(), 2);
    }

    #[test]
    #[ignore]
    fn an_acknowledgement_for_another_crc_is_an_error() {
        let mut outbound = Outbound::new(KEY, vec![entry(1, "1_N7LEM", b"first")]);
        let sent = sends(&outbound.start());
        let data = Frame::decode(&sent[1], &KEY).unwrap();
        let mut liar = AbtpSession::new(KEY);
        liar.acknowledge(0xDEAD_BEEF).unwrap();
        let Action::SendFrame(ack) = &liar.drain_actions()[0] else { panic!() };
        let _ = data;

        assert_eq!(
            outbound.on_frame(ack),
            Err(Error::WrongCrc {
                sent: crc32fast::hash(
                    &Envelope::of(&entry(1, "1_N7LEM", b"first")).encode(b"first")
                ),
                acknowledged: 0xDEAD_BEEF
            })
        );
    }

    #[test]
    #[ignore]
    fn a_transfer_whose_crc_is_not_the_one_announced_is_refused() {
        let mut sender = AbtpSession::new(KEY);
        let payload = envelope().encode(b"hello world");
        let transfer = Transfer {
            transfer_type: TransferType::Mail,
            direction: Direction::Push,
            filename: "12345_N7LEM".into(),
            total_size: payload.len() as u64,
            crc32: 1,
            compressed: false,
        };
        sender.send_init(&transfer).unwrap();
        sender.begin_send(transfer).unwrap();
        sender.send_data(&payload, true).unwrap();
        let frames: Vec<Vec<u8>> = sender
            .drain_actions()
            .into_iter()
            .filter_map(|a| match a {
                Action::SendFrame(f) => Some(f),
                _ => None,
            })
            .collect();

        let mut inbound = Inbound::new(KEY);
        let (kept, back) = receive(&mut inbound, &frames, Ok(()));
        assert!(kept.is_empty());
        let nak = Frame::decode(&back[0], &KEY).unwrap();
        assert_eq!(nak.header.flags, flags::NAK);
        assert_eq!(
            String::from_utf8(nak.payload).unwrap(),
            format!(
                "CRC-32 {:#010x} was announced, {:#010x} arrived",
                1,
                crc32fast::hash(&payload)
            )
        );
    }

    #[test]
    #[ignore]
    fn only_mail_is_accepted() {
        let mut sender = AbtpSession::new(KEY);
        let transfer = Transfer {
            transfer_type: TransferType::File,
            direction: Direction::Push,
            filename: "notes.txt".into(),
            total_size: 0,
            crc32: 0,
            compressed: false,
        };
        sender.send_init(&transfer).unwrap();
        let Action::SendFrame(init) = &sender.drain_actions()[0] else { panic!() };

        let mut inbound = Inbound::new(KEY);
        let steps = inbound.on_frame(init).unwrap();
        let nak = Frame::decode(&answers(&steps)[0], &KEY).unwrap();
        assert_eq!(nak.header.flags, flags::NAK);
        assert_eq!(nak.payload, b"only mail is accepted here");
    }

    #[test]
    #[ignore]
    fn a_payload_that_is_not_an_envelope_is_refused() {
        let mut sender = AbtpSession::new(KEY);
        let transfer = Transfer {
            transfer_type: TransferType::Mail,
            direction: Direction::Push,
            filename: "x".into(),
            total_size: 7,
            crc32: crc32fast::hash(b"no nul!"),
            compressed: false,
        };
        sender.send_init(&transfer).unwrap();
        sender.begin_send(transfer).unwrap();
        sender.send_data(b"no nul!", true).unwrap();
        let frames: Vec<Vec<u8>> = sender
            .drain_actions()
            .into_iter()
            .filter_map(|a| match a {
                Action::SendFrame(f) => Some(f),
                _ => None,
            })
            .collect();

        let mut inbound = Inbound::new(KEY);
        let (kept, back) = receive(&mut inbound, &frames, Ok(()));
        assert!(kept.is_empty());
        let nak = Frame::decode(&back[0], &KEY).unwrap();
        assert_eq!(nak.payload, b"no NUL between the envelope and the body");
        assert_eq!(sender.state(), State::Ready);
    }

    #[test]
    #[ignore]
    fn a_data_frame_reaching_the_sender_is_unexpected() {
        let mut outbound = Outbound::new(KEY, vec![entry(1, "1_N7LEM", b"first")]);
        let sent = sends(&outbound.start());
        assert_eq!(
            outbound.on_frame(&sent[0]),
            Err(Error::Unexpected("an INIT frame from the receiver".into()))
        );
    }
}
