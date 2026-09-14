// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

use std::sync::Arc;

use bytes::{Bytes, BytesMut};
use tokio::time::Duration;
use tokio_util::codec::Decoder;

use crate::core::services::forward::ForwardHandle;
use crate::core::transport::{Connector, Endpoint};
use crate::mail::abtp::Outbound;
use crate::mail::abtp::outbound::Step;
use crate::mail::session::TxEntry;
use crate::protocol::abtp::framing::{self, CobsFrameDecoder};
use crate::protocol::transport::{Adapter, Received};
use crate::types::abtp::Key;
use crate::types::station;

pub const ANSWER_WAIT: Duration = Duration::from_secs(300);

pub async fn run_abtp_session(
    connector: Arc<dyn Connector>,
    fwd: ForwardHandle,
    remote: station::Id,
    endpoint: Endpoint,
    key: Key,
    tx_queue: Vec<TxEntry>,
) {
    let dst = endpoint.to_string();
    log::info!("ABTP[{remote}]: connecting to {dst} ({} messages queued)", tx_queue.len());
    let adapter = match connector.connect(endpoint).await {
        Ok(established) => established.adapter,
        Err(e) => {
            log::warn!("ABTP[{remote}]: connect to {dst} failed: {e}");
            return;
        }
    };
    let outbound = Outbound::new(*key.as_bytes(), tx_queue);
    match exchange(&fwd, &remote, outbound, adapter.as_ref()).await {
        Ok(()) => log::info!("ABTP[{remote}]: session with {dst} complete"),
        Err(e) => log::warn!("ABTP[{remote}]: {e}"),
    }
    adapter.disconnect();
}

async fn exchange(
    fwd: &ForwardHandle,
    remote: &station::Id,
    mut outbound: Outbound,
    l4: &dyn Adapter,
) -> Result<(), String> {
    let steps = outbound.start().map_err(|e| e.to_string())?;
    if perform(fwd, remote, l4, steps).await? {
        return Ok(());
    }
    let mut decoder = CobsFrameDecoder;
    let mut buf = BytesMut::new();
    loop {
        let received = tokio::time::timeout(ANSWER_WAIT, l4.recv())
            .await
            .map_err(|_| format!("no answer from the partner in {}s", ANSWER_WAIT.as_secs()))?;
        match received {
            Ok(Received::Data(data)) => buf.extend_from_slice(&data),
            Ok(Received::Reset(reset)) => {
                return Err(format!(
                    "link reset {reset} with {} message(s) unanswered",
                    outbound.unanswered()
                ));
            }
            Ok(Received::Closed(_)) | Err(_) => {
                return Err(format!(
                    "the partner hung up with {} message(s) unanswered",
                    outbound.unanswered()
                ));
            }
        }
        while let Some(frame) = decoder.decode(&mut buf).map_err(|e| e.to_string())? {
            let steps = outbound.on_frame(&frame).map_err(|e| e.to_string())?;
            if perform(fwd, remote, l4, steps).await? {
                return Ok(());
            }
        }
    }
}

async fn perform(
    fwd: &ForwardHandle,
    remote: &station::Id,
    l4: &dyn Adapter,
    steps: Vec<Step>,
) -> Result<bool, String> {
    for step in steps {
        match step {
            Step::Send(frame) => {
                l4.send(Bytes::from(framing::encode(&frame))).await.map_err(|e| e.to_string())?;
            }
            Step::MarkForwarded(msg_id) => {
                log::info!("ABTP[{remote}]: message #{msg_id} acknowledged");
                fwd.confirm_sent(msg_id, remote.clone()).await.map_err(|e| e.to_string())?;
            }
            Step::Refused { msg_id, reason } => {
                log::warn!("ABTP[{remote}]: message #{msg_id} refused: {reason}");
            }
            Step::Done => return Ok(true),
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    use crate::core::services::forward::ForwardCommand;
    use crate::mail::abtp::Inbound;
    use crate::mail::abtp::inbound;
    use crate::mail::fbb::proposal::{Proposal, ProposalFormat};
    use crate::protocol::abtp::framing::CobsFrameDecoder;
    use crate::protocol::transport::{Close, pair};
    use crate::types::message;
    use bytes::BytesMut;
    use tokio_util::codec::Decoder;

    const KEY: [u8; 32] = [0x42; 32];

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn entry(n: u32, body: &[u8]) -> TxEntry {
        TxEntry {
            proposal: Proposal {
                format: ProposalFormat::Binary,
                msg_type: message::Type::Personal,
                from: "N7LEM".into(),
                to: "VK2DOT".into(),
                at_bbs: "VK2DOT".into(),
                bid: format!("{n}_N7LEM"),
                size: body.len(),
                compressed_size: 0,
            },
            msg_id: message::Id(n),
            body: body.to_vec(),
            created: jiff::Timestamp::UNIX_EPOCH,
            subject: "Hi".into(),
            compressed_body: None,
        }
    }

    fn recording_forward() -> (ForwardHandle, tokio::task::JoinHandle<Vec<(message::Id, String)>>) {
        let (tx, mut rx) = mpsc::channel(4);
        let confirmed = tokio::spawn(async move {
            let mut got = Vec::new();
            while let Some(cmd) = rx.recv().await {
                match cmd {
                    ForwardCommand::ConfirmSent { msg_id, remote } => {
                        got.push((msg_id, remote.to_string()));
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            got
        });
        (ForwardHandle::new(tx), confirmed)
    }

    fn partner(
        far: crate::protocol::transport::ChannelAdapter,
        outcome: Result<(), String>,
    ) -> tokio::task::JoinHandle<Vec<Vec<u8>>> {
        tokio::spawn(async move {
            let mut inbound = Inbound::new(KEY);
            let mut decoder = CobsFrameDecoder;
            let mut buf = BytesMut::new();
            let mut bodies = Vec::new();
            loop {
                match far.recv().await {
                    Ok(Received::Data(data)) => buf.extend_from_slice(&data),
                    Ok(Received::Closed(_)) => return bodies,
                    other => panic!("unexpected {other:?}"),
                }
                while let Some(frame) = decoder.decode(&mut buf).unwrap() {
                    for step in inbound.on_frame(&frame).unwrap() {
                        let frames = match step {
                            inbound::Step::Send(frame) => vec![frame],
                            inbound::Step::Store { body, .. } => {
                                bodies.push(body);
                                inbound.stored(outcome.clone()).unwrap()
                            }
                        };
                        for frame in frames {
                            far.send(Bytes::from(framing::encode(&frame))).await.unwrap();
                        }
                    }
                }
            }
        })
    }

    #[tokio::test]
    async fn every_acknowledged_message_is_confirmed_and_the_session_ends() {
        let (near, far) = pair(8);
        let partner = partner(far, Ok(()));
        let (fwd, confirmed) = recording_forward();
        let outbound = Outbound::new(KEY, vec![entry(1, b"first"), entry(2, b"second")]);

        exchange(&fwd, &id("VK2DOT"), outbound, &near).await.unwrap();
        near.disconnect();
        drop(fwd);

        assert_eq!(partner.await.unwrap(), vec![b"first".to_vec(), b"second".to_vec()]);
        assert_eq!(
            confirmed.await.unwrap(),
            vec![(message::Id(1), "VK2DOT".to_owned()), (message::Id(2), "VK2DOT".to_owned())]
        );
    }

    #[tokio::test]
    async fn a_refused_message_is_not_confirmed() {
        let (near, far) = pair(8);
        let partner = partner(far, Err("no room".into()));
        let (fwd, confirmed) = recording_forward();
        let outbound = Outbound::new(KEY, vec![entry(1, b"first")]);

        exchange(&fwd, &id("VK2DOT"), outbound, &near).await.unwrap();
        near.disconnect();
        drop(fwd);

        assert_eq!(partner.await.unwrap(), vec![b"first".to_vec()]);
        assert_eq!(confirmed.await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn a_partner_that_hangs_up_ends_the_session_with_what_was_confirmed() {
        let (near, far) = pair(8);
        let (fwd, confirmed) = recording_forward();
        let outbound = Outbound::new(KEY, vec![entry(1, b"first")]);
        let hangup = tokio::spawn(async move {
            let Ok(Received::Data(_)) = far.recv().await else { panic!() };
            far.disconnect();
        });

        let err = exchange(&fwd, &id("VK2DOT"), outbound, &near).await.unwrap_err();
        drop(fwd);

        assert_eq!(err, "the partner hung up with 1 message(s) unanswered");
        hangup.await.unwrap();
        assert_eq!(confirmed.await.unwrap(), vec![]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_partner_is_given_up_on() {
        let (near, far) = pair(8);
        let (fwd, _confirmed) = recording_forward();
        let outbound = Outbound::new(KEY, vec![entry(1, b"first")]);
        let t0 = tokio::time::Instant::now();

        let err = exchange(&fwd, &id("VK2DOT"), outbound, &near).await.unwrap_err();

        assert_eq!(err, "no answer from the partner in 300s");
        assert_eq!(t0.elapsed(), ANSWER_WAIT);
        drop(far);
    }

    #[tokio::test]
    async fn an_empty_queue_says_nothing_and_ends() {
        let (near, far) = pair(8);
        let (fwd, _confirmed) = recording_forward();

        exchange(&fwd, &id("VK2DOT"), Outbound::new(KEY, vec![]), &near).await.unwrap();
        near.disconnect();

        assert_eq!(far.recv().await, Ok(Received::Closed(Close::normal())));
    }
}
