// SPDX-License-Identifier: MIT

use log::{info, warn};

use crate::core::services::forward::ForwardError;
use crate::mail::Delivery;
use crate::protocol::didadit::block::InfoFields;
use crate::protocol::didadit::session::{Action, DidaditSession};
use crate::store::StoreError;
use crate::types::message;

use super::{Leave, MailHandles, Mode};
use crate::apps::session::State;
use crate::apps::tty::Tty;
use async_trait::async_trait;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Transfer {
    Download { id: message::Id, name: String },
    Upload,
}

#[derive(Debug, thiserror::Error)]
enum Failed {
    #[error("nothing heard for {0:?}")]
    Idle(std::time::Duration),
    #[error("the other side hung up")]
    HungUp,
    #[error(transparent)]
    Tty(#[from] crate::apps::tty::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Forward(#[from] ForwardError),
    #[error("{0}")]
    Protocol(String),
}

pub(super) struct DidaditMode {
    mail: MailHandles,
    transfer: Transfer,
}

impl DidaditMode {
    pub(crate) fn new(mail: MailHandles, transfer: Transfer) -> Self {
        Self { mail, transfer }
    }

    fn uploaded(&self, state: &State, filename: String, received: Vec<u8>) -> Delivery {
        let operator = state.id.operator();
        Delivery {
            msg_type: message::Type::Personal,
            from: operator.as_str().into(),
            dst: message::Destination::Station { to: operator.as_str().into(), at: None },
            bid: message::Bid::new(&format!(
                "{}_DIDADIT_{}",
                state.node_id(),
                self.mail.clock.now().as_millisecond()
            )),
            subject: filename,
            body: bytes::Bytes::from(received),
            attachments: Vec::new(),
        }
    }

    async fn run_inner(&self, tty: &mut Tty, state: &State) -> Result<String, Failed> {
        match self.transfer.clone() {
            Transfer::Download { id, name } => {
                let body = self.mail.messages.read_body(id)?.into_bytes();
                let info = InfoFields::for_body(name.clone(), &body, None)
                    .map_err(|e| Failed::Protocol(e.to_string()))?;
                let mut session = DidaditSession::new_sender(info);
                session.on_connected();
                send(&mut session, tty, state, &body).await?;
                Ok(format!("sent {name}"))
            }
            Transfer::Upload => {
                let mut session = DidaditSession::new_receiver();
                session.on_connected();
                let (filename, received) = receive(&mut session, tty, state).await?;
                let delivery = self.uploaded(state, filename.clone(), received);
                let stored = self.mail.forward.receive_message(delivery).await?;
                Ok(format!("stored {filename} as message {stored}"))
            }
        }
    }
}

async fn heard(session: &mut DidaditSession, tty: &mut Tty, state: &State) -> Result<(), Failed> {
    let idle = state.idle_timeout;
    let mut chunk = [0u8; 4096];
    let n = tokio::time::timeout(idle, tty.read_raw_bytes(&mut chunk))
        .await
        .map_err(|_| Failed::Idle(idle))??;
    if n == 0 {
        return Err(Failed::HungUp);
    }
    session.receive_bytes(&chunk[..n]);
    Ok(())
}

async fn send(
    session: &mut DidaditSession,
    tty: &mut Tty,
    state: &State,
    body: &[u8],
) -> Result<(), Failed> {
    loop {
        let actions = session.drain_actions();
        if actions.is_empty() {
            heard(session, tty, state).await?;
            continue;
        }
        for action in actions {
            match action {
                Action::Send(bytes) => tty.send_raw(&bytes).await?,
                Action::NeedData { offset, length } => {
                    let start = usize::try_from(offset).unwrap_or(usize::MAX).min(body.len());
                    let end = start.saturating_add(length as usize).min(body.len());
                    session.provide_data(offset, &body[start..end]);
                    if end >= body.len() {
                        session.finish_sending();
                    }
                }
                Action::SendComplete => return Ok(()),
                Action::Error(e) => return Err(Failed::Protocol(e)),
                Action::DeliverData { .. } | Action::TransferComplete { .. } => {
                    return Err(Failed::Protocol("the receiver sent data".into()));
                }
            }
        }
    }
}

async fn receive(
    session: &mut DidaditSession,
    tty: &mut Tty,
    state: &State,
) -> Result<(String, Vec<u8>), Failed> {
    let mut received: Vec<u8> = Vec::new();
    loop {
        let actions = session.drain_actions();
        if actions.is_empty() {
            heard(session, tty, state).await?;
            continue;
        }
        for action in actions {
            match action {
                Action::Send(bytes) => tty.send_raw(&bytes).await?,
                Action::DeliverData { offset, data } => {
                    let at = usize::try_from(offset).unwrap_or(usize::MAX);
                    let end = at.saturating_add(data.len());
                    received.resize(received.len().max(end), 0);
                    received[at..end].copy_from_slice(&data);
                }
                Action::TransferComplete { filename, .. } => return Ok((filename, received)),
                Action::Error(e) => return Err(Failed::Protocol(e)),
                Action::NeedData { .. } | Action::SendComplete => {
                    return Err(Failed::Protocol("the sender asked for data".into()));
                }
            }
        }
    }
}

#[async_trait]
impl Mode for DidaditMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        tty.set_mode(crate::apps::tty::Mode::Raw);
        let outcome = self.run_inner(tty, state).await;
        tty.set_mode(crate::apps::tty::Mode::Cooked);
        let said = match outcome {
            Ok(done) => {
                info!("DIDADIT {}: {done}", state.id);
                format!("*** DIDADIT: {done}")
            }
            Err(e) => {
                warn!("DIDADIT {}: {e}", state.id);
                format!("*** DIDADIT failed: {e}")
            }
        };
        let _ = tty.send(&said).await;
        Some(Leave::Back)
    }

    fn suspend(&mut self, _tty: &mut Tty) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::session::Proven;
    use crate::apps::tty::{self, NetworkHandle};
    use crate::core::services::forward::ForwardHandle;
    use crate::protocol::didadit::session::Action;
    use crate::types::message;
    use crate::types::station;
    use bytes::Bytes;
    use tokio::sync::mpsc;

    struct Wire(mpsc::UnboundedSender<Vec<u8>>);

    impl NetworkHandle for Wire {
        async fn write(&mut self, data: &[u8]) {
            let _ = self.0.send(data.to_vec());
        }
        async fn flush(&mut self) {}
        fn set_mode(&mut self, _mode: crate::apps::tty::Mode) {}
    }

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    #[tokio::test]
    async fn an_upload_names_its_bid_with_the_mail_clock() {
        let (ts, _cancel) = crate::apps::test_helpers::spawn_station();
        let (tx, _rx) = mpsc::channel(4);
        let mode = DidaditMode::new(
            MailHandles {
                clock: crate::types::time::Clock::fixed(jiff::Timestamp::constant(
                    1_700_000_000,
                    123_000_000,
                )),
                messages: ts.messages.clone(),
                profiles: ts.profiles.clone(),
                forward: ForwardHandle::new(tx),
                identity: ts.identity.clone(),
            },
            Transfer::Upload,
        );
        let state = State::new(id("VK2DOT-7"), Proven::Nothing, id("N7LEM"));
        assert_eq!(
            mode.uploaded(&state, "notes.txt".into(), b"notes".to_vec()),
            Delivery {
                msg_type: message::Type::Personal,
                from: "VK2DOT".into(),
                dst: crate::test_util::station("VK2DOT", ""),
                bid: message::Bid::new("N7LEM_DIDADIT_1700000000123"),
                subject: "notes.txt".into(),
                body: Bytes::from_static(b"notes"),
                attachments: Vec::new(),
            }
        );
    }

    #[tokio::test]
    async fn a_download_delivers_the_message_body_to_a_didadit_receiver() {
        let (ts, _cancel) = crate::apps::test_helpers::spawn_station();
        let stored = ts
            .messages
            .create_message(
                crate::test_util::header(
                    1,
                    message::Type::Personal,
                    "VK2DOT",
                    "N7LEM",
                    "Notes",
                    jiff::Timestamp::constant(1_700_000_000, 0),
                ),
                "hello over didadit",
            )
            .unwrap();
        let (forward_tx, _forward_rx) = mpsc::channel(4);
        let mail = MailHandles {
            clock: crate::types::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0)),
            messages: ts.messages.clone(),
            profiles: ts.profiles.clone(),
            forward: ForwardHandle::new(forward_tx),
            identity: ts.identity.clone(),
        };
        let (wire_tx, mut wire_rx) = mpsc::unbounded_channel();
        let (reader, writer, feed_tx) = tty::spawn(
            tty::Config { echo: None, line_ending: tty::LineEnding::Cr, mode: tty::Mode::Raw },
            Wire(wire_tx),
        );
        let mut tty = tty::Tty::new(reader, writer, None);
        let mut state = State::new(id("N7LEM"), Proven::Nothing, id("VK2DOT"));
        let name = format!("{stored}_Notes.txt");
        let mut mode =
            DidaditMode::new(mail, Transfer::Download { id: stored, name: name.clone() });

        let sending = tokio::spawn(async move { mode.run(&mut tty, &mut state).await });

        let mut receiver = DidaditSession::new_receiver();
        receiver.on_connected();
        let mut got = Vec::new();
        let done = loop {
            let mut finished = None;
            for action in receiver.drain_actions() {
                match action {
                    Action::Send(bytes) => feed_tx.send(Bytes::from(bytes)).await.unwrap(),
                    Action::DeliverData { offset, data } => {
                        let at = usize::try_from(offset).unwrap();
                        got.resize(got.len().max(at + data.len()), 0);
                        got[at..at + data.len()].copy_from_slice(&data);
                    }
                    Action::TransferComplete { filename, .. } => finished = Some(filename),
                    other => panic!("the receiver was asked {other:?}"),
                }
            }
            if let Some(filename) = finished {
                break filename;
            }
            let bytes = tokio::time::timeout(std::time::Duration::from_secs(5), wire_rx.recv())
                .await
                .expect("the sender went quiet")
                .expect("the sender hung up");
            receiver.receive_bytes(&bytes);
        };

        assert_eq!(done, name);
        assert_eq!(got, b"hello over didadit");
        assert_eq!(sending.await.unwrap(), Some(Leave::Back));
    }
}
