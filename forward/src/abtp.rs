// SPDX-License-Identifier: ISC

//! Authenticated Block Transfer Protocol (ABTP).
//!
//! A modern, authenticated mail transfer protocol featuring:
//!
//! - **COBS framing**: Consistent Overhead Byte Stuffing for efficient,
//!   constant-overhead framing via the [`cobs`] crate.
//! - **HMAC-SHA256 authentication**: Per-frame integrity verification using
//!   session keys derived from SRP-6a exchanges.
//! - **Selective retransmission**: Block-oriented recovery of missing frames
//!   without restarting the entire transfer.
//!
//! # Protocol Overview
//!
//! ```text
//! [COBS-encoded frame] 0x00  (delimiter)
//!
//! Frame layout (inside COBS envelope):
//! ┌───────┬─────┬─────┬──────┬─────┬──────┬─────┬─────────┬──────┐
//! │ Flags │ Ver │ Dir │ Type │ Seq │ Retx │ Len │ Payload │ HMAC │
//! │  1B   │ 1B  │ 1B  │ 1B   │ 2B  │  2B  │ 2B  │ 0-64k  │ 16B  │
//! └───────┴─────┴─────┴──────┴─────┴──────┴─────┴─────────┴──────┘
//! ```
//!
//! # Modules
//!
//! - [`frame`] — Frame encoding, decoding, and types.
//! - [`framing`] — COBS framing and stream reassembly.
//! - [`handshake`] — SRP-6a key exchange before the first frame.
//! - [`session`] — Session state machine and transfer context.

pub mod frame;
pub mod framing;
pub mod handshake;
pub mod session;

use std::collections::VecDeque;
use winnow::combinator::terminated;
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::take_till;

use serde::{Deserialize, Serialize};

use bytes::Bytes;

use crate::abtp::session::AbtpSession;
use crate::abtp::session::Action;
use crate::abtp::session::Transfer;
use crate::fbb::proposal;
use crate::session::TxEntry;
use urf_mail::Delivery;
use urf_mail::abtp::Key;
use urf_mail::message;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Envelope {
    #[serde(flatten)]
    header: proposal::Header,
    subject: message::Subject,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum EnvelopeError {
    #[error("no NUL between the envelope and the body")]
    NoSeparator,
    #[error("envelope: {0}")]
    Header(String),
}

impl Envelope {
    pub(crate) fn of(entry: &TxEntry) -> Self {
        Self { header: entry.proposal.header.clone(), subject: entry.subject.clone() }
    }

    pub(crate) fn encode(&self, body: &[u8]) -> Vec<u8> {
        let header = serde_json::to_vec(self).expect("an envelope is plain strings");
        let mut payload = Vec::with_capacity(header.len() + 1 + body.len());
        payload.extend_from_slice(&header);
        payload.push(0);
        payload.extend_from_slice(body);
        payload
    }

    pub(crate) fn decode(payload: &[u8]) -> Result<(Self, &[u8]), EnvelopeError> {
        let mut input = payload;
        let header: &[u8] = terminated(take_till::<_, _, ContextError>(0.., 0u8), 0u8)
            .parse_next(&mut input)
            .map_err(|_| EnvelopeError::NoSeparator)?;
        let envelope =
            serde_json::from_slice(header).map_err(|e| EnvelopeError::Header(e.to_string()))?;
        Ok((envelope, input))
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
    #[error("no transfer is waiting to be answered")]
    NothingToAnswer,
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
        pub fn new(key: &Key, queue: Vec<TxEntry>) -> Self {
            Self { session: AbtpSession::new(key), queue: queue.into(), in_flight: None }
        }

        pub fn start(&mut self) -> Result<Vec<Step>, Error> {
            let mut steps = Vec::new();
            self.next(&mut steps)?;
            Ok(steps)
        }

        pub fn on_frame(&mut self, frame: &[u8]) -> Result<Vec<Step>, Error> {
            self.session.receive_frame(frame)?;
            let mut steps = Vec::new();
            self.collect(&mut steps)?;
            Ok(steps)
        }

        pub fn on_timeout(&mut self) -> Result<Vec<Step>, Error> {
            self.session.on_timeout();
            let mut steps = Vec::new();
            self.collect(&mut steps)?;
            Ok(steps)
        }

        pub fn unanswered(&self) -> usize {
            self.queue.len() + usize::from(self.in_flight.is_some())
        }

        fn next(&mut self, steps: &mut Vec<Step>) -> Result<(), Error> {
            let Some(entry) = self.queue.pop_front() else {
                steps.push(Step::Done);
                return Ok(());
            };
            let payload = Envelope::of(&entry).encode(&entry.body);
            let crc32 = crc32fast::hash(&payload);
            let transfer = Transfer {
                filename: entry.proposal.header.bid.to_string(),
                total_size: payload.len() as u64,
                crc32,
            };
            self.session.send_init(&transfer)?;
            self.session.begin_send()?;
            self.session.send_data(&payload, true)?;
            self.in_flight = Some(InFlight { msg_id: entry.msg_id, crc32 });
            self.collect(steps)
        }

        fn collect(&mut self, steps: &mut Vec<Step>) -> Result<(), Error> {
            for action in self.session.drain_actions() {
                match action {
                    Action::SendFrame(frame) => steps.push(Step::Send(frame)),
                    Action::Acknowledged { crc32 } => {
                        let in_flight = self.in_flight.take().ok_or_else(|| {
                            Error::Unexpected("an acknowledgment with nothing in flight".into())
                        })?;
                        if crc32 != in_flight.crc32 {
                            return Err(Error::WrongCrc {
                                sent: in_flight.crc32,
                                acknowledged: crc32,
                            });
                        }
                        steps.push(Step::MarkForwarded(in_flight.msg_id));
                        self.next(steps)?;
                    }
                    Action::Refused(reason) => {
                        let in_flight = self.in_flight.take().ok_or_else(|| {
                            Error::Unexpected("a refusal with nothing in flight".into())
                        })?;
                        steps.push(Step::Refused { msg_id: in_flight.msg_id, reason });
                        self.next(steps)?;
                    }
                    Action::TransferRequested(_) => {
                        return Err(Error::Unexpected("an INIT frame from the receiver".into()));
                    }
                    Action::DeliverPayload(_) | Action::TransferComplete { .. } => {
                        return Err(Error::Unexpected("data from the receiver".into()));
                    }
                }
            }
            Ok(())
        }
    }
}

pub mod inbound {
    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Step {
        Send(Vec<u8>),
        Store(Delivery),
    }

    enum Stage {
        Idle,
        Receiving { expected: u32, body: Vec<u8> },
        Answering { crc32: u32 },
    }

    pub struct Inbound {
        session: AbtpSession,
        stage: Stage,
    }

    impl Inbound {
        pub fn new(key: &Key) -> Self {
            Self { session: AbtpSession::new(key), stage: Stage::Idle }
        }

        pub fn on_frame(&mut self, frame: &[u8]) -> Result<Vec<Step>, Error> {
            self.session.receive_frame(frame)?;
            let mut steps = Vec::new();
            loop {
                let actions = self.session.drain_actions();
                if actions.is_empty() {
                    return Ok(steps);
                }
                for action in actions {
                    match action {
                        Action::SendFrame(frame) => steps.push(Step::Send(frame)),
                        Action::TransferRequested(transfer) => {
                            self.stage =
                                Stage::Receiving { expected: transfer.crc32, body: Vec::new() };
                            self.session.begin_receive(transfer)?;
                        }
                        Action::DeliverPayload(data) => match &mut self.stage {
                            Stage::Receiving { body, .. } => body.extend_from_slice(&data),
                            Stage::Idle | Stage::Answering { .. } => {
                                return Err(Error::Unexpected(
                                    "data with no transfer begun".into(),
                                ));
                            }
                        },
                        Action::TransferComplete { crc32 } => {
                            let Stage::Receiving { expected, body } =
                                std::mem::replace(&mut self.stage, Stage::Idle)
                            else {
                                return Err(Error::Unexpected(
                                    "a completion with no transfer begun".into(),
                                ));
                            };
                            self.complete(expected, &body, crc32, &mut steps)?;
                        }
                        Action::Acknowledged { .. } | Action::Refused(_) => {
                            return Err(Error::Unexpected("an answer from the sender".into()));
                        }
                    }
                }
            }
        }

        fn complete(
            &mut self,
            expected: u32,
            received: &[u8],
            crc32: u32,
            steps: &mut Vec<Step>,
        ) -> Result<(), Error> {
            if crc32 != expected {
                let reason =
                    format!("CRC-32 {expected:#010x} was announced, {crc32:#010x} arrived");
                self.session.refuse(&reason)?;
                return Ok(());
            }
            match Envelope::decode(received) {
                Ok((envelope, body)) => {
                    self.stage = Stage::Answering { crc32 };
                    let body = Bytes::copy_from_slice(body);
                    steps.push(Step::Store(envelope.header.delivery(envelope.subject, body)));
                }
                Err(e) => self.session.refuse(&e.to_string())?,
            }
            Ok(())
        }

        pub fn stored(
            &mut self,
            outcome: Result<(), impl std::fmt::Display>,
        ) -> Result<Vec<Vec<u8>>, Error> {
            let crc32 = match std::mem::replace(&mut self.stage, Stage::Idle) {
                Stage::Answering { crc32 } => crc32,
                other => {
                    self.stage = other;
                    return Err(Error::NothingToAnswer);
                }
            };
            match outcome {
                Ok(()) => self.session.acknowledge(crc32)?,
                Err(reason) => self.session.refuse(&reason.to_string())?,
            }
            Ok(session::frames(self.session.drain_actions()))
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
    use crate::abtp::frame::Frame;
    use crate::abtp::frame::Kind as FrameKind;
    use crate::abtp::session::State;
    use crate::fbb::proposal;

    use urf_mail::abtp::testing::key;

    fn entry(id: u32, bid: &str, body: &[u8]) -> TxEntry {
        TxEntry {
            subject: "Test message".into(),
            ..crate::test_util::tx_entry(id, bid, "VK2DOT", body)
        }
    }

    fn envelope() -> Envelope {
        Envelope {
            header: proposal::Header {
                msg_type: message::Type::Personal,
                from: urf_mail::message::testing::originator("N7LEM"),
                to: urf_mail::message::testing::recipient("VK2DOT"),
                at_bbs: urf_mail::message::At::new("NOAM"),
                bid: urf_mail::message::Bid::new("12345_N7LEM").unwrap(),
            },
            subject: "Test message".into(),
        }
    }

    #[test]
    fn the_envelope_is_json_then_nul_then_the_body() {
        let payload = envelope().encode(b"hello world");
        let mut expected = br#"{"msg_type":"P","from":"N7LEM","to":"VK2DOT","at":"NOAM","bid":"12345_N7LEM","subject":"Test message"}"#.to_vec();
        expected.push(0);
        expected.extend_from_slice(b"hello world");
        assert_eq!(payload, expected);
        assert_eq!(Envelope::decode(&payload), Ok((envelope(), &b"hello world"[..])));
    }

    #[test]
    fn an_envelope_with_a_blank_bid_is_refused() {
        let mut payload =
            br#"{"msg_type":"P","from":"N7LEM","to":"VK2DOT","at":"","bid":"","subject":"Hi"}"#
                .to_vec();
        payload.push(0);
        assert_eq!(
            Envelope::decode(&payload),
            Err(EnvelopeError::Header(r#""" is not a word at line 1 column 77"#.into()))
        );
    }

    #[test]
    fn a_subject_with_line_breaks_in_an_envelope_is_read_as_one_line() {
        let payload = br#"{"msg_type":"P","from":"N7LEM","to":"VK2DOT","at":"","bid":"1_N7LEM","subject":"x\r/EX\rK 1"}"#;
        let (envelope, _) = Envelope::decode(&[&payload[..], b"\0"].concat()).unwrap();
        assert_eq!(envelope.subject.as_str(), "x /EX K 1");
    }

    #[test]
    fn an_envelope_from_or_to_what_is_not_a_name_is_refused() {
        let decoded = |from: &str, to: &str| {
            let header = format!(
                r#"{{"msg_type":"P","from":"{from}","to":"{to}","at":"","bid":"1_N7LEM","subject":"Hi"}}"#
            );
            Envelope::decode(&[header.as_bytes(), b"\0"].concat()).map(|(envelope, _)| envelope)
        };
        let refused = |why: &str| Err(EnvelopeError::Header(why.into()));
        assert_eq!(
            decoded("N7LEM", r"ALL\rK 1"),
            refused(r#""ALL\rK 1" is not a word at line 1 column 86"#)
        );
        assert_eq!(
            decoded("N7 LEM", "ALL"),
            refused(r#""N7 LEM" is not a sender at line 1 column 82"#)
        );
    }

    #[test]
    fn an_envelope_to_an_at_that_is_not_a_bbs_is_refused() {
        let payload = br#"{"msg_type":"P","from":"N7LEM","to":"ALL","at":"W1\u001bAW","bid":"1_N7LEM","subject":"Hi"}"#;
        assert_eq!(
            Envelope::decode(&[&payload[..], b"\0"].concat()),
            Err(EnvelopeError::Header(r#""W1\u{1b}AW" is not a word at line 1 column 91"#.into()))
        );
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

    type Kept = Vec<Delivery>;

    fn receive(
        inbound: &mut Inbound,
        frames: &[Vec<u8>],
        stored: &Result<(), String>,
    ) -> (Kept, Vec<Vec<u8>>) {
        let mut kept = Vec::new();
        let mut back = Vec::new();
        for frame in frames {
            let steps = inbound.on_frame(frame).unwrap();
            back.extend(answers(&steps));
            for step in steps {
                if let inbound::Step::Store(delivery) = step {
                    kept.push(delivery);
                    back.extend(inbound.stored(stored.clone()).unwrap());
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
    fn two_messages_travel_and_each_is_marked_forwarded_when_acknowledged() {
        let mut outbound = Outbound::new(
            &key(),
            vec![entry(1, "1_N7LEM", b"first"), entry(2, "2_N7LEM", b"second")],
        );
        let mut inbound = Inbound::new(&key());

        let first = outbound.start().unwrap();
        assert_eq!(sends(&first).len(), 2, "INIT and one data frame: {first:?}");
        let (kept, back) = receive(&mut inbound, &sends(&first), &Ok(()));
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].bid.as_deref(), Some("1_N7LEM"));
        assert_eq!(kept[0].body, &b"first"[..]);

        let second = reply(&mut outbound, &back);
        assert_eq!(second[0], outbound::Step::MarkForwarded(message::Id(1)));
        assert_eq!(sends(&second).len(), 2);
        let (kept, back) = receive(&mut inbound, &sends(&second), &Ok(()));
        assert_eq!(kept[0].body, &b"second"[..]);

        let end = reply(&mut outbound, &back);
        assert_eq!(end, vec![outbound::Step::MarkForwarded(message::Id(2)), outbound::Step::Done]);
    }

    #[test]
    fn an_empty_queue_is_done_at_once() {
        let mut outbound = Outbound::new(&key(), vec![]);
        assert_eq!(outbound.unanswered(), 0);
        assert_eq!(outbound.start().unwrap(), vec![outbound::Step::Done]);
    }

    #[test]
    fn what_is_unanswered_is_the_queue_and_what_is_in_flight() {
        let mut outbound = Outbound::new(
            &key(),
            vec![entry(1, "1_N7LEM", b"first"), entry(2, "2_N7LEM", b"second")],
        );
        let mut inbound = Inbound::new(&key());
        assert_eq!(outbound.unanswered(), 2);

        let first = outbound.start().unwrap();
        assert_eq!(outbound.unanswered(), 2);
        let (_, back) = receive(&mut inbound, &sends(&first), &Ok(()));
        let second = reply(&mut outbound, &back);
        assert_eq!(outbound.unanswered(), 1);
        let (_, back) = receive(&mut inbound, &sends(&second), &Ok(()));
        reply(&mut outbound, &back);
        assert_eq!(outbound.unanswered(), 0);
    }

    #[test]
    fn a_refused_message_is_not_marked_and_the_next_is_sent() {
        let mut outbound = Outbound::new(
            &key(),
            vec![entry(1, "1_N7LEM", b"first"), entry(2, "2_N7LEM", b"second")],
        );
        let mut inbound = Inbound::new(&key());

        let first = outbound.start().unwrap();
        let (_, back) = receive(&mut inbound, &sends(&first), &Err("no room".into()));

        let second = reply(&mut outbound, &back);
        assert_eq!(
            second[0],
            outbound::Step::Refused { msg_id: message::Id(1), reason: "no room".into() }
        );
        assert!(!second.contains(&outbound::Step::MarkForwarded(message::Id(1))));
        assert_eq!(sends(&second).len(), 2);
    }

    #[test]
    fn an_acknowledgment_for_another_crc_is_an_error() {
        let mut outbound = Outbound::new(&key(), vec![entry(1, "1_N7LEM", b"first")]);
        let sent = sends(&outbound.start().unwrap());
        let mut liar = AbtpSession::new(&key());
        liar.receive_frame(&sent[0]).unwrap();
        liar.acknowledge(0xDEAD_BEEF).unwrap();
        let Action::SendFrame(ack) = &liar.drain_actions()[1] else { panic!() };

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
    fn a_transfer_whose_crc_is_not_the_one_announced_is_refused() {
        let mut sender = AbtpSession::new(&key());
        let payload = envelope().encode(b"hello world");
        let transfer =
            Transfer { filename: "12345_N7LEM".into(), total_size: payload.len() as u64, crc32: 1 };
        sender.send_init(&transfer).unwrap();
        sender.begin_send().unwrap();
        sender.send_data(&payload, true).unwrap();
        let frames = session::frames(sender.drain_actions());

        let mut inbound = Inbound::new(&key());
        let (kept, back) = receive(&mut inbound, &frames, &Ok(()));
        assert!(kept.is_empty());
        let nak = Frame::decode(&back[0], &key()).unwrap();
        assert_eq!(nak.header.kind, FrameKind::Nak);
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
    fn a_payload_that_is_not_an_envelope_is_refused() {
        let mut sender = AbtpSession::new(&key());
        let transfer =
            Transfer { filename: "x".into(), total_size: 7, crc32: crc32fast::hash(b"no nul!") };
        sender.send_init(&transfer).unwrap();
        sender.begin_send().unwrap();
        sender.send_data(b"no nul!", true).unwrap();
        let frames = session::frames(sender.drain_actions());

        let mut inbound = Inbound::new(&key());
        let (kept, back) = receive(&mut inbound, &frames, &Ok(()));
        assert!(kept.is_empty());
        let nak = Frame::decode(&back[0], &key()).unwrap();
        assert_eq!(nak.payload, b"no NUL between the envelope and the body");
        assert_eq!(sender.state(), State::Ready);
    }

    #[test]
    fn a_data_frame_reaching_the_sender_is_unexpected() {
        let mut outbound = Outbound::new(&key(), vec![entry(1, "1_N7LEM", b"first")]);
        let sent = sends(&outbound.start().unwrap());
        assert_eq!(
            outbound.on_frame(&sent[0]),
            Err(Error::Unexpected("an INIT frame from the receiver".into()))
        );
    }

    mod properties {
        use super::*;
        use proptest::collection::vec;
        use proptest::prelude::*;

        fn originator() -> impl Strategy<Value = message::Originator> {
            prop_oneof![
                any::<String>()
                    .prop_filter_map("a sender", |text| message::Originator::parse(&text).ok()),
                "[a-z0-9.]{1,10}@[a-z0-9]{1,10}\\.[a-z]{2,3}"
                    .prop_map(|address| message::Originator::Email(address.parse().unwrap())),
            ]
        }

        fn msg_type() -> impl Strategy<Value = message::Type> {
            prop_oneof![
                Just(message::Type::Personal),
                Just(message::Type::Bulletin),
                Just(message::Type::Traffic),
            ]
        }

        fn envelope() -> impl Strategy<Value = Envelope> {
            (
                originator(),
                any::<String>()
                    .prop_filter_map("an addressee", |text| message::Recipient::new(&text)),
                proptest::option::of("[^\\s]+"),
                "[^\\s]{1,3}|[!-~]{1,12}".prop_filter_map("a BID", |bid| message::Bid::new(&bid)),
                any::<String>(),
                msg_type(),
            )
                .prop_map(|(from, to, at, bid, subject, msg_type)| Envelope {
                    header: proposal::Header {
                        msg_type,
                        from,
                        to,
                        at_bbs: at.as_deref().and_then(message::At::new),
                        bid,
                    },
                    subject: subject.into(),
                })
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn an_envelope_and_its_body_decode_back(
                original in envelope(),
                body in vec(any::<u8>(), 0..512),
            ) {
                let payload = original.encode(&body);
                prop_assert_eq!(Envelope::decode(&payload), Ok((original, body.as_slice())));
            }

            #[test]
            fn any_payload_is_an_envelope_or_is_refused(
                payload in vec(any::<u8>(), 0..512),
                header in any::<String>(),
                body in vec(any::<u8>(), 0..64),
            ) {
                let _ = Envelope::decode(&payload);
                let mut marked = header.into_bytes();
                marked.push(0);
                marked.extend_from_slice(&body);
                let _ = Envelope::decode(&marked);
            }
        }
    }
}
