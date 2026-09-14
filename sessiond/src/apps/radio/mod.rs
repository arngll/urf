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
    use crate::mail::abtp::Outbound;
    use crate::mail::abtp::outbound::Step;
    use crate::mail::fbb::proposal::{Proposal, ProposalFormat};
    use crate::mail::session::TxEntry;
    use crate::protocol::abtp::frame::{Frame, flags};
    use crate::protocol::abtp::framing::{self, CobsFrameDecoder};
    use crate::protocol::transport::{Received, pair};
    use crate::types::config::AbtpPartner;
    use crate::types::message;
    use bytes::{Bytes, BytesMut};
    use tokio_util::codec::Decoder;

    const KEY: [u8; 32] = [0x42; 32];

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    #[tokio::test]
    async fn an_abtp_caller_is_answered_in_binary_from_the_first_byte() {
        let (ts, _cancel) = spawn_station();
        let (tx, mut rx) = mpsc::channel(4);
        let stored = tokio::spawn(async move {
            let mut bids = Vec::new();
            while let Some(cmd) = rx.recv().await {
                match cmd {
                    ForwardCommand::AbtpPartner { reply, .. } => {
                        let _ = reply.send(Some(AbtpPartner { key: KEY.into(), call: None }));
                    }
                    ForwardCommand::ReceiveMessage { bid, reply, .. } => {
                        let _ = reply.send(Ok(message::Id(3)));
                        bids.push(bid);
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            bids
        });
        let maker = Maker::with_mail(
            ts.station_view(),
            ts.engine_handles(),
            MailHandles { messages: ts.messages.clone(), forward: ForwardHandle::new(tx) },
        );
        let record =
            SessionRecord::new(id("N7LEM"), id("VK2DOT-3"), Origin::Engine(Protocol::Ax25));
        let key = ts.sessions.inner().write().unwrap().insert(record);
        let (near, far) = pair(8);
        let session = tokio::spawn(handle_radio_session(
            maker,
            ts.app_modes(),
            ts.sessions.clone(),
            key,
            id("N7LEM"),
            Arc::new(near),
            "Welcome\r".into(),
            id("VK2DOT"),
            Protocol::Ax25,
            Next::Abtp,
        ));

        let mut outbound = Outbound::new(
            KEY,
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
            }],
        );
        let mut wire = Vec::new();
        for step in outbound.start().unwrap() {
            if let Step::Send(frame) = step {
                wire.extend_from_slice(&framing::encode(&frame));
            }
        }
        far.send(Bytes::from(wire)).await.unwrap();

        let mut buf = BytesMut::new();
        let mut decoder = CobsFrameDecoder;
        let ack = loop {
            match far.recv().await.unwrap() {
                Received::Data(data) => buf.extend_from_slice(&data),
                other => panic!("unexpected {other:?}"),
            }
            if let Some(frame) = decoder.decode(&mut buf).unwrap() {
                break frame;
            }
        };
        assert_eq!(Frame::decode(&ack, &KEY).unwrap().header.flags, flags::ACK);
        assert_eq!(outbound.on_frame(&ack).unwrap()[0], Step::MarkForwarded(message::Id(1)));

        far.disconnect();
        session.await.unwrap().unwrap();
        drop(ts);
        assert_eq!(stored.await.unwrap(), vec!["1_N7LEM".to_owned()]);
    }
}
