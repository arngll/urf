// SPDX-License-Identifier: MIT

//! TNC emulator server — PTY read loop and node integration.
//!
//! Opens a PTY, feeds bytes to the TNC2 state machine,
//! and routes resulting actions (connect/disconnect/data) through
//! the node's shared state to the packet node.  Portable across
//! Unix platforms (Linux, FreeBSD, OpenBSD, DragonFly).

use std::collections::HashMap;
#[cfg(unix)]
use std::os::fd::{AsRawFd, BorrowedFd};

#[cfg(unix)]
use tokio::io::Interest;
#[cfg(unix)]
use tokio::io::unix::AsyncFd;
use tokio::sync::mpsc;

use crate::core::sessions::SessionEvent;
use std::sync::Arc;

use crate::core::transport::{Connector, spawn_event_shim};
use crate::protocol::transport::Adapter;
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
    let fd = master.as_raw_fd();
    let async_fd = AsyncFd::with_interest(master, Interest::READABLE)?;

    let mut session = Session::new(config.id, config.streams);

    // Stream index → (SessionKey, event_rx)
    let mut active_sessions: HashMap<u8, (Arc<dyn Adapter>, mpsc::Receiver<SessionEvent>)> =
        HashMap::new();

    // Send initial prompt
    // Safety: fd is valid for the lifetime of the async task (owned by async_fd).
    pty_write(unsafe { BorrowedFd::borrow_raw(fd) }, b"cmd: ");

    let mut read_buf = [0u8; 512];

    loop {
        tokio::select! {
            // Poll PTY for input from external software
            readable = async_fd.readable() => {
                let mut guard = readable?;

                match guard.try_io(|_| {
                    // Safety: fd is valid for the lifetime of the async task.
                    let bfd = unsafe { BorrowedFd::borrow_raw(fd) };
                    nix::unistd::read(bfd, &mut read_buf)
                        .map_err(std::io::Error::from)
                }) {
                    Ok(Ok(0)) => {
                        log::info!("TNC emulator: PTY closed");
                        break;
                    }
                    Ok(Ok(n)) => {
                        let actions = session.process_input(&read_buf[..n]);
                        dispatch_tnc_actions(fd, &connector, &mut active_sessions, actions).await;
                    }
                    Ok(Err(e)) => {
                        log::debug!("TNC emulator: read error: {e}");
                        break;
                    }
                    Err(_would_block) => {
                        // Not ready yet — continue
                    }
                }
            }

            // Poll active session events
            _ = poll_tnc_sessions(fd, &mut session, &mut active_sessions) => {}
        }
    }

    Ok(())
}

/// Dispatch TNC actions produced by the state machine.
#[cfg(unix)]
async fn dispatch_tnc_actions(
    fd: std::os::unix::io::RawFd,
    connector: &Arc<dyn Connector>,
    sessions: &mut HashMap<u8, (Arc<dyn Adapter>, mpsc::Receiver<SessionEvent>)>,
    actions: Vec<Action>,
) {
    for action in actions {
        // Safety: fd is valid for the lifetime of the enclosing async task.
        let bfd = unsafe { BorrowedFd::borrow_raw(fd) };
        match action {
            Action::Output(data) => {
                pty_write(bfd, &data);
            }
            Action::Connect { stream, dst, user } => {
                // A TNC2 `C <call>` names no port, so the engine
                // routes it as a circuit; `user` is the TNC's MYCALL.
                log::debug!("TNC emu: stream {stream} connecting to {dst}");
                let endpoint = crate::core::transport::Endpoint::Netrom { dst, user };
                match connector.connect(endpoint).await {
                    Ok(established) => {
                        let adapter = established.adapter;
                        let event_rx = spawn_event_shim(adapter.clone());
                        sessions.insert(stream, (adapter, event_rx));
                    }
                    Err(e) => {
                        let msg = format!("*** CONNECT FAILED: {e}\r\ncmd: ");
                        pty_write(bfd, msg.as_bytes());
                    }
                }
            }
            Action::Disconnect { stream } => {
                if let Some((adapter, _rx)) = sessions.remove(&stream) {
                    adapter.disconnect();
                }
            }
            Action::SendData { stream, data } => {
                if let Some((adapter, _)) = sessions.get(&stream) {
                    let _ = adapter.send(bytes::Bytes::from(data)).await;
                }
            }
            Action::SendUnproto { data } => {
                // UI frames — would need transmit_ui, but for TNC emulator
                // these are typically monitor-only. Log and discard.
                log::trace!("TNC emu: UNPROTO data ({} bytes)", data.len());
            }
        }
    }
}

/// Poll all active TNC sessions for events and feed results back to the PTY.
#[cfg(unix)]
async fn poll_tnc_sessions(
    fd: std::os::unix::io::RawFd,
    session: &mut Session,
    active: &mut HashMap<u8, (Arc<dyn Adapter>, mpsc::Receiver<SessionEvent>)>,
) {
    if active.is_empty() {
        // No sessions — park forever so tokio::select! picks PTY branch
        std::future::pending::<()>().await;
        return;
    }

    // Poll each session receiver
    let mut disconnected_streams = Vec::new();
    for (&stream, (_sk, rx)) in active.iter_mut() {
        // Safety: fd is valid for the lifetime of the enclosing async task.
        let bfd = unsafe { BorrowedFd::borrow_raw(fd) };
        match rx.try_recv() {
            Ok(SessionEvent::Connected) => {
                let actions = session.on_connected(stream);
                for a in actions {
                    if let Action::Output(data) = a {
                        pty_write(bfd, &data);
                    }
                }
            }
            Ok(SessionEvent::Data(data)) => {
                let actions = session.on_data_received(stream, &data);
                for a in actions {
                    if let Action::Output(d) = a {
                        pty_write(bfd, &d);
                    }
                }
            }
            Ok(SessionEvent::Reset(reset)) => {
                log::info!("TNC stream {stream}: link reset {reset}");
            }
            Ok(SessionEvent::Disconnected(_)) | Ok(SessionEvent::ConnectFailed { .. }) => {
                let actions = session.on_disconnected(stream);
                for a in actions {
                    if let Action::Output(d) = a {
                        pty_write(bfd, &d);
                    }
                }
                disconnected_streams.push(stream);
            }
            Err(_) => {}
        }
    }

    for s in disconnected_streams {
        active.remove(&s);
    }

    // Small yield to avoid busy-spinning
    tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;
}

/// Synchronous write to PTY master fd.
#[cfg(unix)]
fn pty_write(fd: BorrowedFd<'_>, data: &[u8]) {
    if data.is_empty() {
        return;
    }
    let _ = nix::unistd::write(fd, data);
}
