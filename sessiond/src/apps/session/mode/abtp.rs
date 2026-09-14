// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! ABTP session mode.
//!
//! Design: [abtp-wiring](/docs/design/abtp-wiring.md)
//!
//! Handles inbound ABTP connections.  An ABTP session uses raw binary
//! transport with COBS framing and HMAC-SHA256 authenticated frames.
//! The sans-IO [`AbtpSession`] state machine drives the protocol;
//! this module wires it to session IO and the message store.

use std::future::Future;
use std::pin::Pin;

use bytes::BytesMut;
use tokio_util::codec::Decoder;
use tracing::{debug, info, warn};

use crate::protocol::abtp::{
    framing::{self, CobsFrameDecoder},
    session::{AbtpSession, Action},
};

use super::{MailHandles, Mode, Next};
use crate::apps::session::{Io, State};

/// Inbound ABTP session mode.
///
/// Ephemeral — created fresh for each ABTP connection, never cached.
/// Phase 1 uses a pre-shared key; SRP-6a key exchange will replace
/// this in a later phase.
pub(super) struct AbtpMode {
    mail: MailHandles,
    /// 32-byte session key for HMAC frame authentication.
    session_key: [u8; 32],
}

impl AbtpMode {
    pub fn new(mail: MailHandles, session_key: [u8; 32]) -> Self {
        Self { mail, session_key }
    }

    /// Inner run loop — separated so `run` can bracket with raw mode.
    async fn run_inner<I: Io>(&mut self, io: &mut I, _state: &mut State) -> Option<Next> {
        let _ = &self.mail;
        let mut session = AbtpSession::new(self.session_key);
        let mut decoder = CobsFrameDecoder;
        let mut buf = BytesMut::with_capacity(4096);
        let mut read_buf = [0u8; 1024];
        let mut payload_acc: Vec<u8> = Vec::new();

        loop {
            // Read bytes from transport.
            match io.read_raw_bytes(&mut read_buf).await {
                Ok(0) => break, // EOF
                Ok(n) => buf.extend_from_slice(&read_buf[..n]),
                Err(_) => break,
            }

            // Extract and process all complete COBS frames.
            loop {
                match decoder.decode(&mut buf) {
                    Ok(Some(frame_data)) => {
                        if let Err(e) = session.receive_frame(&frame_data) {
                            warn!("ABTP frame error: {e}");
                            continue;
                        }

                        for action in session.drain_actions() {
                            match action {
                                Action::SendFrame(data) => {
                                    let encoded = framing::encode(&data);
                                    if io.send_raw(&encoded).await.is_err() {
                                        return None;
                                    }
                                }
                                Action::TransferRequested(transfer) => {
                                    info!(
                                        "ABTP transfer requested: type={:?}, size={}",
                                        transfer.transfer_type, transfer.total_size
                                    );
                                    payload_acc.clear();
                                    if let Err(e) = session.begin_receive(transfer) {
                                        warn!("ABTP: {e}");
                                        return None;
                                    }
                                }
                                Action::DeliverPayload(data) => {
                                    debug!("ABTP payload chunk: {} bytes", data.len());
                                    payload_acc.extend_from_slice(&data);
                                }
                                Action::TransferComplete { crc32 } => {
                                    info!(
                                        "ABTP transfer complete: {} bytes, CRC32={crc32:#010x}",
                                        payload_acc.len()
                                    );
                                    // Phase 1: log the completed transfer.
                                    // Future: deliver to ForwardHandle / message store.
                                    payload_acc.clear();
                                }
                                Action::Close(reason) => {
                                    if let Some(ref r) = reason {
                                        info!("ABTP session closed: {r}");
                                    }
                                    return None;
                                }
                                Action::Acknowledged { .. } | Action::Refused(_) => {}
                            }
                        }
                    }
                    Ok(None) => break, // Need more data
                    Err(e) => {
                        warn!("COBS decode error: {e}");
                        return None;
                    }
                }
            }
        }

        None // Disconnect on EOF
    }
}

impl<I: Io> Mode<I> for AbtpMode {
    fn run<'a>(
        &'a mut self,
        io: &'a mut I,
        state: &'a mut State,
    ) -> Pin<Box<dyn Future<Output = Option<Next>> + Send + 'a>> {
        Box::pin(async move {
            io.set_raw(true);
            let result = self.run_inner(io, state).await;
            io.set_raw(false);
            result
        })
    }

    fn suspend(&mut self, _io: &mut I) {
        // Ephemeral mode — nothing to preserve.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    use crate::apps::session::mock_io::MockIo;
    use crate::apps::test_helpers::spawn_station;
    use crate::core::services::forward::{ForwardCommand, ForwardHandle};
    use crate::mail::Rejection;
    use crate::mail::abtp::Outbound;
    use crate::mail::abtp::outbound::Step;
    use crate::mail::fbb::proposal::{Proposal, ProposalFormat};
    use crate::mail::session::TxEntry;
    use crate::protocol::abtp::frame::{Frame, flags};
    use crate::protocol::abtp::session::AbtpSession;
    use crate::types::message;
    use crate::types::station;

    const KEY: [u8; 32] = [0x42; 32];

    type Received = (message::Type, String, String, String, String, String, Vec<u8>);

    fn recording_forward(
        answer: Result<message::Id, Rejection>,
    ) -> (ForwardHandle, tokio::task::JoinHandle<Vec<Received>>) {
        let (tx, mut rx) = mpsc::channel(4);
        let stored = tokio::spawn(async move {
            let mut got = Vec::new();
            while let Some(cmd) = rx.recv().await {
                match cmd {
                    ForwardCommand::ReceiveMessage {
                        msg_type,
                        from,
                        to,
                        at_bbs,
                        bid,
                        subject,
                        body,
                        reply,
                        ..
                    } => {
                        let _ = reply.send(answer.clone());
                        got.push((msg_type, from, to, at_bbs, bid, subject, body));
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            got
        });
        (ForwardHandle::new(tx), stored)
    }

    fn entry(bid: &str, body: &[u8]) -> TxEntry {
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
            msg_id: message::Id(1),
            body: body.to_vec(),
            created: jiff::Timestamp::UNIX_EPOCH,
            subject: "Hello".into(),
            compressed_body: None,
        }
    }

    fn wire_of(entry: TxEntry) -> (Outbound, Vec<u8>) {
        let mut outbound = Outbound::new(KEY, vec![entry]);
        let mut wire = Vec::new();
        for step in outbound.start().unwrap() {
            if let Step::Send(frame) = step {
                wire.extend_from_slice(&framing::encode(&frame));
            }
        }
        (outbound, wire)
    }

    fn frames_in(raw: &[u8]) -> Vec<Frame> {
        let mut buf = BytesMut::from(raw);
        let mut decoder = CobsFrameDecoder;
        let mut frames = Vec::new();
        while let Ok(Some(frame)) = decoder.decode(&mut buf) {
            frames.push(Frame::decode(&frame, &KEY).unwrap());
        }
        frames
    }

    async fn run(forward: ForwardHandle, wire: &[u8]) -> (Option<Next>, Vec<u8>) {
        let (ts, _cancel) = spawn_station();
        let mail = MailHandles { messages: ts.messages.clone(), forward };
        let mut mode = AbtpMode::new(mail, KEY);
        let mut io = MockIo::new();
        io.unread(wire);
        let mut state = State::new(
            station::Id::parse("N7LEM").unwrap(),
            false,
            station::Id::parse("VK2DOT").unwrap(),
        );
        let next = Mode::<MockIo>::run(&mut mode, &mut io, &mut state).await;
        (next, io.take_raw_output())
    }

    #[tokio::test]
    #[ignore]
    async fn a_message_that_arrives_is_stored_and_acknowledged() {
        let (forward, stored) = recording_forward(Ok(message::Id(9)));
        let (mut outbound, wire) = wire_of(entry("1_N7LEM", b"hello world"));

        let (next, answered) = run(forward, &wire).await;

        assert_eq!(next, None);
        assert_eq!(
            stored.await.unwrap(),
            vec![(
                message::Type::Personal,
                "N7LEM".to_owned(),
                "VK2DOT".to_owned(),
                "NOAM".to_owned(),
                "1_N7LEM".to_owned(),
                "Hello".to_owned(),
                b"hello world".to_vec(),
            )]
        );
        let frames = frames_in(&answered);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].header.flags, flags::ACK);
        let steps = outbound.on_frame(&frames[0].encode(&KEY)).unwrap();
        assert_eq!(steps, vec![Step::MarkForwarded(message::Id(1)), Step::Done]);
    }

    #[tokio::test]
    #[ignore]
    async fn a_message_the_store_already_knows_is_acknowledged_too() {
        let (forward, _stored) = recording_forward(Err(Rejection::DuplicateBid("1_N7LEM".into())));
        let (_, wire) = wire_of(entry("1_N7LEM", b"hello world"));

        let (_, answered) = run(forward, &wire).await;

        assert_eq!(frames_in(&answered)[0].header.flags, flags::ACK);
    }

    #[tokio::test]
    #[ignore]
    async fn a_message_the_store_cannot_keep_is_refused_with_the_reason() {
        let (forward, _stored) = recording_forward(Err(Rejection::Store("disk full".into())));
        let (_, wire) = wire_of(entry("1_N7LEM", b"hello world"));

        let (_, answered) = run(forward, &wire).await;

        let frames = frames_in(&answered);
        assert_eq!(frames[0].header.flags, flags::NAK);
        assert_eq!(frames[0].payload, b"forward: disk full");
    }

    #[tokio::test]
    #[ignore]
    async fn a_frame_under_another_key_ends_the_session() {
        let (forward, stored) = recording_forward(Ok(message::Id(9)));
        let mut stranger = AbtpSession::new([0x99; 32]);
        stranger.send_init(&Default::default()).unwrap();
        let crate::protocol::abtp::session::Action::SendFrame(init) = &stranger.drain_actions()[0]
        else {
            panic!()
        };
        let wire = framing::encode(init);

        let (next, answered) = run(forward, &wire).await;

        assert_eq!(next, None);
        assert!(answered.is_empty());
        assert!(stored.await.unwrap().is_empty());
    }
}
