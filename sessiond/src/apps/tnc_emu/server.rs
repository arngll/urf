// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! TNC emulator server — PTY read loop and node integration.
//!
//! Opens a PTY, feeds bytes to the TNC2 or DED state machine,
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
use crate::types::config::TncEmuPortConfig;
use crate::types::station;

#[cfg(unix)]
use super::pty::{PtyConfig, open_pty};
use super::tnc2::{Action, Session};

/// TNC emulator configuration (runtime copy with parsed mode).
#[derive(Debug, Clone)]
pub struct Config {
    pub enabled: bool,
    pub mode: Mode,
    pub pty_path: String,
    pub streams: u8,
    pub callsign: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: Mode::Tnc2,
            pty_path: "/tmp/ubpq-tnc".into(),
            streams: 4,
            callsign: String::new(),
        }
    }
}

/// TNC emulator protocol mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Tnc2,
    Ded,
}

impl From<&TncEmuPortConfig> for Config {
    fn from(pc: &TncEmuPortConfig) -> Self {
        Self {
            enabled: pc.enabled,
            mode: if pc.mode.eq_ignore_ascii_case("DED") { Mode::Ded } else { Mode::Tnc2 },
            pty_path: pc.pty_path.clone(),
            streams: pc.streams,
            callsign: pc.callsign.as_ref().map(|id| id.to_string()).unwrap_or_default(),
        }
    }
}

/// Start the TNC emulator for a given configuration.
///
/// Opens a PTY, wraps its master fd in `AsyncFd`, and runs an event loop
/// that bridges the TNC2 state machine to the packet node via the circuit mux.
///
/// Returns `Ok(())` after spawning the background task, or `Err` if the PTY
/// could not be opened.
#[cfg(unix)]
pub fn start_tnc_emulator(
    config: Config,
    connector: Arc<dyn Connector>,
    node_id: station::Id,
) -> Result<(), std::io::Error> {
    if !config.enabled {
        return Ok(());
    }

    let pty_config = PtyConfig { symlink_path: config.pty_path.clone() };
    let master = open_pty(&pty_config)?;

    log::info!(
        "TNC emulator started: mode={:?}, pty={}, streams={}, call={}",
        config.mode,
        config.pty_path,
        config.streams,
        config.callsign,
    );

    tokio::spawn(async move {
        if let Err(e) = tnc_emu_loop(master, config, connector, node_id).await {
            log::error!("TNC emulator exited: {e}");
        }
    });

    Ok(())
}

/// Stub for non-Linux platforms.
#[cfg(not(unix))]
pub fn start_tnc_emulator(
    _config: Config,
    _connector: Arc<dyn Connector>,
    _node_id: station::Id,
) -> Result<(), std::io::Error> {
    log::warn!("TNC emulator not supported on this platform");
    Ok(())
}

/// Main async event loop for a TNC emulator instance.
#[cfg(unix)]
async fn tnc_emu_loop(
    master: nix::pty::PtyMaster,
    config: Config,
    connector: Arc<dyn Connector>,
    node_id: station::Id,
) -> Result<(), Box<dyn std::error::Error>> {
    let fd = master.as_raw_fd();
    let async_fd = AsyncFd::with_interest(master, Interest::READABLE)?;

    let mut session = Session::new(&config.callsign, config.streams);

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
                        dispatch_tnc_actions(
                            fd, &connector, &node_id, &mut active_sessions, &config.callsign, actions,
                        ).await;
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
    node_id: &station::Id,
    sessions: &mut HashMap<u8, (Arc<dyn Adapter>, mpsc::Receiver<SessionEvent>)>,
    my_id: &str,
    actions: Vec<Action>,
) {
    for action in actions {
        // Safety: fd is valid for the lifetime of the enclosing async task.
        let bfd = unsafe { BorrowedFd::borrow_raw(fd) };
        match action {
            Action::Output(data) => {
                pty_write(bfd, &data);
            }
            Action::Connect { stream, call } => {
                let user = match station::Id::parse(my_id) {
                    Ok(id) => id,
                    Err(e) => {
                        let msg = format!("*** BAD CALLSIGN: {e}\r\ncmd: ");
                        pty_write(bfd, msg.as_bytes());
                        continue;
                    }
                };
                let dst = match station::Id::parse(&call) {
                    Ok(id) => id,
                    Err(e) => {
                        let msg = format!("*** BAD DEST CALL: {e}\r\ncmd: ");
                        pty_write(bfd, msg.as_bytes());
                        continue;
                    }
                };
                // A TNC2 `C <call>` names no port, so the engine
                // routes it as a circuit; `user` is the TNC's MYCALL.
                let _ = node_id;
                let endpoint = crate::core::transport::Endpoint::Netrom { dst, user };
                match connector.connect(endpoint).await {
                    Ok(established) => {
                        let adapter = established.adapter;
                        let event_rx = spawn_event_shim(adapter.clone());
                        sessions.insert(stream, (adapter, event_rx));
                        log::debug!("TNC emu: stream {stream} connecting to {call}");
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
            Ok(SessionEvent::Connected { .. }) => {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::station;

    #[test]
    fn default_config() {
        let c = Config::default();
        assert!(!c.enabled);
        assert_eq!(c.mode, Mode::Tnc2);
        assert_eq!(c.pty_path, "/tmp/ubpq-tnc");
        assert_eq!(c.streams, 4);
        assert!(c.callsign.is_empty());
    }

    #[test]
    fn config_clone() {
        let c = Config {
            enabled: true,
            mode: Mode::Ded,
            pty_path: "/dev/tnc0".into(),
            streams: 8,
            callsign: "N7LEM".into(),
        };
        let c2 = c.clone();
        assert!(c2.enabled);
        assert_eq!(c2.mode, Mode::Ded);
        assert_eq!(c2.streams, 8);
        assert_eq!(c2.callsign, "N7LEM");
    }

    #[test]
    fn from_port_config_tnc2() {
        let pc = TncEmuPortConfig {
            enabled: true,
            mode: "TNC2".into(),
            pty_path: "/tmp/tnc0".into(),
            streams: 4,
            callsign: Some(station::Id::parse("VK2DOT").unwrap()),
            appl_mask: 0,
        };
        let c = Config::from(&pc);
        assert!(c.enabled);
        assert_eq!(c.mode, Mode::Tnc2);
        assert_eq!(c.pty_path, "/tmp/tnc0");
        assert_eq!(c.streams, 4);
        assert_eq!(c.callsign, "VK2DOT");
    }

    #[test]
    fn from_port_config_ded() {
        let pc = TncEmuPortConfig {
            enabled: true,
            mode: "DED".into(),
            pty_path: "/tmp/ded0".into(),
            streams: 8,
            callsign: Some(station::Id::parse("W1AW").unwrap()),
            appl_mask: 1,
        };
        let c = Config::from(&pc);
        assert_eq!(c.mode, Mode::Ded);
    }

    #[test]
    fn from_port_config_case_insensitive() {
        let pc = TncEmuPortConfig {
            enabled: true,
            mode: "ded".into(),
            pty_path: String::new(),
            streams: 1,
            callsign: None,
            appl_mask: 0,
        };
        let c = Config::from(&pc);
        assert_eq!(c.mode, Mode::Ded);
    }

    #[cfg(unix)]
    #[test]
    fn pty_write_empty_is_noop() {
        use std::os::fd::AsFd;
        // Empty data short-circuits before any syscall.
        pty_write(std::io::stdin().as_fd(), b"");
    }
}
