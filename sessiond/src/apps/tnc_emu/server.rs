// SPDX-License-Identifier: MIT

//! TNC emulator server — PTY read loop and node integration.
//!
//! Opens a PTY, feeds bytes to the TNC2 state machine,
//! and routes resulting actions (connect/disconnect/data) through
//! the node's shared state to the packet node.  Portable across
//! Unix platforms (Linux, FreeBSD, OpenBSD, DragonFly).

use std::collections::HashMap;
#[cfg(unix)]
use tokio::io::Interest;
#[cfg(unix)]
use tokio::io::unix::AsyncFd;
#[cfg(unix)]
use tokio_stream::wrappers::ReceiverStream;
#[cfg(unix)]
use tokio_stream::{StreamExt, StreamMap};

use crate::core::sessions::SessionEvent;
use std::sync::Arc;

use crate::core::transport::{Connector, spawn_event_shim};
use crate::protocol::transport::Sender;
use crate::types::config::tnc_emu::PortConfig;

#[cfg(unix)]
use super::pty::{PtyConfig, open_pty};
use super::tnc2::{Action, Session};

/// Start the TNC emulator for a given configuration.
///
/// Opens a PTY, wraps its master fd in `AsyncFd`, and runs an event loop
/// that bridges the TNC2 state machine to the packet node via the circuit mux.
///
/// Returns `Ok(())` after spawning the background task, or `Err` if the PTY
/// could not be opened.
#[cfg(unix)]
pub fn start_tnc_emulator(
    config: &PortConfig,
    connector: Arc<dyn Connector>,
) -> Result<(), std::io::Error> {
    if !config.enabled {
        return Ok(());
    }

    let pty_config = PtyConfig { symlink_path: config.pty_path.clone() };
    let master = open_pty(&pty_config)?;

    log::info!(
        "TNC emulator started: pty={}, streams={}, call={}",
        config.pty_path.display(),
        config.streams,
        config.id,
    );

    let config = config.clone();
    tokio::spawn(async move {
        if let Err(e) = tnc_emu_loop(master, config, connector).await {
            log::error!("TNC emulator exited: {e}");
        }
    });

    Ok(())
}

/// Stub for non-Linux platforms.
#[cfg(not(unix))]
pub fn start_tnc_emulator(
    _config: &PortConfig,
    _connector: Arc<dyn Connector>,
) -> Result<(), std::io::Error> {
    log::warn!("TNC emulator not supported on this platform");
    Ok(())
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Main async event loop for a TNC emulator instance.
#[cfg(unix)]
async fn tnc_emu_loop(
    master: nix::pty::PtyMaster,
    config: PortConfig,
    connector: Arc<dyn Connector>,
) -> Result<(), Error> {
    let pty = AsyncFd::with_interest(master, Interest::READABLE | Interest::WRITABLE)?;

    let mut session = Session::new(config.id, config.streams);
    let mut senders: HashMap<u8, Sender> = HashMap::new();
    let mut events: StreamMap<u8, ReceiverStream<SessionEvent>> = StreamMap::new();

    pty_write(&pty, b"cmd: ").await?;

    let mut read_buf = [0u8; 512];

    loop {
        tokio::select! {
            readable = pty.readable() => {
                let mut guard = readable?;
                match guard.try_io(|inner| {
                    nix::unistd::read(inner.get_ref(), &mut read_buf).map_err(std::io::Error::from)
                }) {
                    Ok(Ok(0)) => {
                        log::info!("TNC emulator: PTY closed");
                        break;
                    }
                    Ok(Ok(n)) => {
                        let actions = session.process_input(&read_buf[..n]);
                        dispatch_tnc_actions(&pty, &connector, &mut senders, &mut events, actions)
                            .await?;
                    }
                    Ok(Err(e)) => {
                        log::debug!("TNC emulator: read error: {e}");
                        break;
                    }
                    Err(_would_block) => {}
                }
            }

            Some((stream, event)) = events.next(), if !events.is_empty() => {
                let actions = match event {
                    SessionEvent::Connected => session.on_connected(stream),
                    SessionEvent::Data(data) => session.on_data_received(stream, &data),
                    SessionEvent::Reset(reset) => {
                        log::info!("TNC stream {stream}: link reset {reset}");
                        Vec::new()
                    }
                    SessionEvent::Disconnected(_) => {
                        senders.remove(&stream);
                        events.remove(&stream);
                        session.on_disconnected(stream)
                    }
                };
                dispatch_tnc_actions(&pty, &connector, &mut senders, &mut events, actions).await?;
            }
        }
    }

    Ok(())
}

/// Dispatch TNC actions produced by the state machine.
#[cfg(unix)]
async fn dispatch_tnc_actions(
    pty: &AsyncFd<nix::pty::PtyMaster>,
    connector: &Arc<dyn Connector>,
    senders: &mut HashMap<u8, Sender>,
    events: &mut StreamMap<u8, ReceiverStream<SessionEvent>>,
    actions: Vec<Action>,
) -> Result<(), Error> {
    for action in actions {
        match action {
            Action::Output(data) => {
                pty_write(pty, &data).await?;
            }
            Action::Connect { stream, dst, user } => {
                // A TNC2 `C <call>` names no port, so the engine
                // routes it as a circuit; `user` is the TNC's MYCALL.
                log::debug!("TNC emu: stream {stream} connecting to {dst}");
                let endpoint = crate::core::transport::Endpoint::Netrom { dst, user };
                match connector.connect(endpoint).await {
                    Ok(established) => {
                        let (sender, reader) = established.circuit.split();
                        senders.insert(stream, sender);
                        events.insert(stream, ReceiverStream::new(spawn_event_shim(reader)));
                    }
                    Err(e) => {
                        let msg = format!("*** CONNECT FAILED: {e}\r\ncmd: ");
                        pty_write(pty, msg.as_bytes()).await?;
                    }
                }
            }
            Action::Disconnect { stream } => {
                events.remove(&stream);
                if let Some(sender) = senders.remove(&stream) {
                    sender.disconnect();
                }
            }
            Action::SendData { stream, data } => {
                if let Some(sender) = senders.get(&stream) {
                    let _ = sender.send(bytes::Bytes::from(data)).await;
                }
            }
            Action::SendUnproto { data } => {
                // UI frames — would need transmit_ui, but for TNC emulator
                // these are typically monitor-only. Log and discard.
                log::trace!("TNC emu: UNPROTO data ({} bytes)", data.len());
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
async fn pty_write(pty: &AsyncFd<nix::pty::PtyMaster>, data: &[u8]) -> Result<(), Error> {
    let mut written = 0;
    while written < data.len() {
        let mut guard = pty.writable().await?;
        match guard.try_io(|inner| {
            nix::unistd::write(inner.get_ref(), &data[written..]).map_err(std::io::Error::from)
        }) {
            Ok(wrote) => written += wrote?,
            Err(_would_block) => {}
        }
    }
    Ok(())
}
