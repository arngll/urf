// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Radio session handler — serves over-the-air users via AX.25 or NETROM.
//!
//! Each incoming radio session gets a spawned task that runs a
//! [`session::Session`](crate::apps::session::Session) backed by a TTY.
//! The TTY handles line editing, echo, and mode switching; the radio
//! transport provides a [`RadioNetworkHandle`](io::RadioNetworkHandle)
//! for output and a bridging task for input.

pub mod io;

use std::sync::Arc;

use crate::core::sessions::Sessions;
use crate::core::transport::Protocol;
use crate::protocol::transport::Adapter;
use crate::types::keys::SessionKey;
use crate::types::station;

use crate::apps::session;
use crate::apps::tty;

/// Handle an incoming radio session (L2 uplink or L4 NETROM).
///
/// For L4 circuits, sends CTEXT then enters the command loop.
/// For L2 links, CTEXT was already sent at L2 level — only the
/// prompt is sent here.  `initial` is the mode the caller reached:
/// the node, the BBS, chat, or an external program, as the
/// destination callsign decided.
#[allow(clippy::too_many_arguments)]
pub async fn handle_radio_session(
    maker: session::mode::Maker,
    app_modes: Arc<session::mode::AppModes<tty::TtyIo>>,
    sessions: Sessions,
    session_key: SessionKey,
    remote: station::Id,
    adapter: Arc<dyn Adapter>,
    ctext: String,
    node_id: station::Id,
    protocol: Protocol,
    initial: session::mode::Next,
) -> Result<(), session::Error> {
    let state = session::State::from_key(remote, false, node_id, session_key);

    // Spawn TTY with radio network handle.
    let network = io::RadioNetworkHandle::new(adapter.clone());
    let interactive = initial == session::mode::Next::Node;
    let echo = interactive.then_some(tty::EchoPolicy::Character);
    let mode =
        if initial == session::mode::Next::Abtp { tty::Mode::Raw } else { tty::Mode::Cooked };
    let tty_config = tty::Config { echo, line_ending: tty::LineEnding::Cr, mode };
    let (tty_reader, tty_writer, feed_tx) = tty::spawn(tty_config, network);

    // Bridging task: SessionEvent → TTY feed channel.
    tokio::spawn(io::radio_bridge(adapter.clone(), feed_tx));

    let mut io = tty::TtyIo::new(tty_reader, tty_writer, echo);

    if interactive {
        // L2 links: CTEXT already sent at L2 on SABM acceptance.
        // L4 circuits: send CTEXT here (no L2 link to queue it on).
        if matches!(protocol, Protocol::Netrom | Protocol::Inp3 | Protocol::Rose)
            && !ctext.is_empty()
        {
            session::Io::send(&mut io, &ctext).await?;
        }

        let prompt = state.prompt();
        session::Io::send(&mut io, &prompt).await?;
    }

    let mut session = session::Session::new(io, state, maker, app_modes, initial);

    // Run the unified command/mode loop.
    let _ = session.run().await;

    // Tear down the link and deregister from the session registry.
    let _ = session.io.flush().await;
    adapter.disconnect();
    session.state.close(&sessions);

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    use crate::apps::session::mode::{MailHandles, Maker, Next};
    use crate::apps::test_helpers::spawn_station;
    use crate::core::services::forward::{ForwardCommand, ForwardHandle};
    use crate::core::sessions::{Origin, SessionRecord};
    use crate::mail::Rejection;
    use crate::mail::abtp::Outbound;
    use crate::mail::abtp::outbound::Step;
    use crate::mail::fbb::proposal::{Proposal, ProposalFormat};
    use crate::mail::session::TxEntry;
    use crate::protocol::abtp::frame::{Frame, flags};
    use crate::protocol::abtp::framing::{self, CobsFrameDecoder};
    use crate::protocol::abtp::handshake::{self, Caller};
    use crate::protocol::transport::{ChannelAdapter, Received, pair};
    use crate::store::profile::{SrpCredentials, Store as _};
    use crate::types::abtp::Key;
    use crate::types::crypto::srp;
    use crate::types::message;
    use bytes::{Bytes, BytesMut};
    use tokio_util::codec::Decoder;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    type Stored = (String, String, String, Vec<u8>);

    /// VK2DOT's station answering an ABTP call from N7LEM, whose
    /// password there is `registered` (or none), with a forward task
    /// that answers every message with `outcome`: the caller's end of
    /// the circuit, the session, and what the task was given.
    async fn vk2dot(
        registered: Option<&str>,
        outcome: Result<message::Id, Rejection>,
    ) -> (ChannelAdapter, tokio::task::JoinHandle<()>, tokio::task::JoinHandle<Vec<Stored>>) {
        let (ts, _cancel) = spawn_station();
        if let Some(password) = registered {
            let reg = srp::register_with_salt(b"N7LEM", password.as_bytes(), &[0xAB; 32]);
            ts.profiles.get_or_create("N7LEM", jiff::Timestamp::UNIX_EPOCH).unwrap();
            ts.profiles
                .set_srp_credentials(
                    "N7LEM",
                    &SrpCredentials { salt: reg.salt, verifier: reg.verifier },
                )
                .unwrap();
        }
        let (tx, mut rx) = mpsc::channel(4);
        let stored = tokio::spawn(async move {
            let mut got = Vec::new();
            while let Some(cmd) = rx.recv().await {
                match cmd {
                    ForwardCommand::IsPartner { reply, .. } => {
                        let _ = reply.send(true);
                    }
                    ForwardCommand::ReceiveMessage { from, to, bid, body, reply, .. } => {
                        let _ = reply.send(outcome.clone());
                        got.push((from, to, bid, body));
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            got
        });
        let maker = Maker::with_mail(
            ts.station_view(),
            ts.engine_handles(),
            MailHandles {
                messages: ts.messages.clone(),
                profiles: ts.profiles.clone(),
                forward: ForwardHandle::new(tx),
            },
        );
        let record =
            SessionRecord::new(id("N7LEM"), id("VK2DOT-3"), Origin::Engine(Protocol::Ax25));
        let key = ts.sessions.inner().write().unwrap().insert(record);
        let (near, far) = pair(8);
        let session = tokio::spawn(async move {
            let _ts = ts;
            handle_radio_session(
                maker,
                _ts.app_modes(),
                _ts.sessions.clone(),
                key,
                id("N7LEM"),
                Arc::new(near),
                "Welcome\r".into(),
                id("VK2DOT"),
                Protocol::Ax25,
                Next::Abtp,
            )
            .await
            .unwrap();
        });
        (far, session, stored)
    }

    async fn send(far: &ChannelAdapter, frame: Vec<u8>) {
        far.send(Bytes::from(framing::encode(&frame))).await.unwrap();
    }

    async fn next(
        far: &ChannelAdapter,
        decoder: &mut CobsFrameDecoder,
        buf: &mut BytesMut,
    ) -> Vec<u8> {
        loop {
            if let Some(frame) = decoder.decode(buf).unwrap() {
                return frame;
            }
            match far.recv().await.unwrap() {
                Received::Data(data) => buf.extend_from_slice(&data),
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    /// N7LEM identifies itself with `password`: the session key, or
    /// what the answerer said instead.
    async fn identify(
        far: &ChannelAdapter,
        decoder: &mut CobsFrameDecoder,
        buf: &mut BytesMut,
        password: &str,
    ) -> Result<Key, handshake::Error> {
        let mut caller = Caller::new(&id("N7LEM"), password);
        send(far, caller.hello()).await;
        let proof = caller.on_challenge(&next(far, decoder, buf).await)?;
        send(far, proof).await;
        caller.on_confirmation(&next(far, decoder, buf).await)
    }

    fn one_message() -> Vec<TxEntry> {
        vec![TxEntry {
            proposal: Proposal {
                format: ProposalFormat::Binary,
                msg_type: message::Type::Personal,
                from: "N7LEM".into(),
                to: "VK2DOT".into(),
                at_bbs: "VK2DOT".into(),
                bid: "1_N7LEM".into(),
                size: 5,
                compressed_size: 0,
            },
            msg_id: message::Id(1),
            body: b"hello".to_vec(),
            created: jiff::Timestamp::UNIX_EPOCH,
            subject: "Hi".into(),
            compressed_body: None,
        }]
    }

    /// Identify, send one message, and answer with what came back:
    /// the flags of the answer and the outbound steps it produced.
    async fn deliver_one(
        far: &ChannelAdapter,
        password: &str,
    ) -> Result<(u8, Vec<Step>), handshake::Error> {
        let mut decoder = CobsFrameDecoder;
        let mut buf = BytesMut::new();
        let key = identify(far, &mut decoder, &mut buf, password).await?;
        let mut outbound = Outbound::new(*key.as_bytes(), one_message());
        for step in outbound.start().unwrap() {
            if let Step::Send(frame) = step {
                send(far, frame).await;
            }
        }
        let answer = next(far, &mut decoder, &mut buf).await;
        let flags = Frame::decode(&answer, key.as_bytes()).unwrap().header.flags;
        Ok((flags, outbound.on_frame(&answer).unwrap()))
    }

    #[tokio::test]
    async fn an_abtp_caller_proves_its_password_and_its_message_is_stored() {
        let (far, session, stored) = vk2dot(Some("s3cret"), Ok(message::Id(3))).await;

        let (flags, steps) = deliver_one(&far, "s3cret").await.unwrap();

        assert_eq!(flags, flags::ACK);
        assert_eq!(steps, vec![Step::MarkForwarded(message::Id(1)), Step::Done]);
        far.disconnect();
        session.await.unwrap();
        assert_eq!(
            stored.await.unwrap(),
            vec![(
                "N7LEM".to_owned(),
                "VK2DOT".to_owned(),
                "1_N7LEM".to_owned(),
                b"hello".to_vec()
            )]
        );
    }

    #[tokio::test]
    async fn a_wrong_password_is_refused_and_nothing_is_stored() {
        let (far, session, stored) = vk2dot(Some("s3cret"), Ok(message::Id(3))).await;

        let err = deliver_one(&far, "wrong").await.unwrap_err();

        assert_eq!(err, handshake::Error::Refused("the caller's proof is wrong".into()));
        session.await.unwrap();
        assert_eq!(stored.await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn a_caller_with_no_password_here_is_refused() {
        let (far, session, stored) = vk2dot(None, Ok(message::Id(3))).await;

        let err = deliver_one(&far, "s3cret").await.unwrap_err();

        assert_eq!(err, handshake::Error::Refused("N7LEM has no password here".into()));
        session.await.unwrap();
        assert_eq!(stored.await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn a_message_the_store_already_knows_is_acknowledged_too() {
        let (far, session, _stored) =
            vk2dot(Some("s3cret"), Err(Rejection::DuplicateBid("1_N7LEM".into()))).await;

        let (flags, steps) = deliver_one(&far, "s3cret").await.unwrap();

        assert_eq!(flags, flags::ACK);
        assert_eq!(steps[0], Step::MarkForwarded(message::Id(1)));
        far.disconnect();
        session.await.unwrap();
    }

    #[tokio::test]
    async fn a_message_the_store_cannot_keep_is_refused_with_the_reason() {
        let (far, session, _stored) =
            vk2dot(Some("s3cret"), Err(Rejection::Store("disk full".into()))).await;

        let (flags, steps) = deliver_one(&far, "s3cret").await.unwrap();

        assert_eq!(flags, flags::NAK);
        assert_eq!(
            steps[0],
            Step::Refused { msg_id: message::Id(1), reason: "forward: disk full".into() }
        );
        far.disconnect();
        session.await.unwrap();
    }
}
