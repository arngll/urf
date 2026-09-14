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
    let tty_config =
        tty::Config { echo, line_ending: tty::LineEnding::Cr, mode: tty::Mode::Cooked };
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
