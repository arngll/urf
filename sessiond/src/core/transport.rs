// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! Control-plane seam to the protocol engine.
//!
//! Design: [extraction](/docs/design/extraction.md)
//!
//! The session server never touches a frame.  Everything below the
//! session layer — AX.25 links, NET/ROM circuits, digipeating,
//! timers — lives in the protocol engine (ukza) on the far side of
//! this seam.  [`Connector`] is the control plane: opening outbound
//! connections and sending unnumbered data.  Per-connection byte
//! flow uses [`crate::protocol::transport::Adapter`].
//!
//! [`Unattached`] is the stand-in until the gRPC client to ukza
//! exists: every operation fails with [`ConnectError::NoBackend`]
//! and no ports are offered.  Services that render protocol state
//! show it as absent — never as fabricated zeros.

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::core::session;
use crate::protocol::transport::Adapter;
use crate::types::{port, station};
use bytes::Bytes;

/// Why a connection attempt failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectError {
    /// No protocol backend is attached.
    NoBackend,
    /// The backend refused the request or could not reach the remote.
    Failed(String),
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoBackend => write!(f, "no protocol backend attached"),
            Self::Failed(reason) => write!(f, "connect failed: {reason}"),
        }
    }
}

impl std::error::Error for ConnectError {}

/// Control-plane interface to the protocol engine.
///
/// The gRPC client to ukza implements this.  Test doubles implement
/// it over in-memory channels (see
/// [`crate::protocol::transport::pair`]).
#[async_trait::async_trait]
pub trait Connector: Send + Sync {
    /// Open an outbound connection to `remote`.
    ///
    /// `port` selects the engine channel for the connect; `None`
    /// lets the engine route (e.g. NET/ROM).  `via` is the
    /// digipeater path for direct links.  Resolves once the
    /// connection is established — backpressure and retries live
    /// below the seam.
    async fn connect(
        &self,
        local: station::Id,
        remote: station::Id,
        port: Option<port::Num>,
        via: &[station::Id],
    ) -> Result<Arc<dyn Adapter>, ConnectError>;

    /// Send an unnumbered (UI) text frame — beacons, CQ, APRS RF.
    ///
    /// `src` is the transmitting identity (APRS beacons may use a
    /// distinct SSID).  The payload is text (PID 0xF0); protocol
    /// broadcasts like NODES originate inside the engine.
    async fn send_ui(
        &self,
        port: port::Num,
        src: station::Id,
        dst: station::Id,
        path: &[station::Id],
        payload: Bytes,
    ) -> Result<(), ConnectError>;

    /// Ports currently offered by the engine (empty when unattached).
    fn ports(&self) -> BTreeSet<port::Num>;

    /// Hand incoming sessions to `router` for as long as the engine
    /// runs.
    ///
    /// The engine pushes a session as it is accepted; the router
    /// decides which service answers it.  Called once at startup,
    /// before any session can arrive.
    fn listen(&self, router: Arc<dyn session::Router>);
}

/// The null backend: no engine attached.
///
/// Every connect and transmit fails with
/// [`ConnectError::NoBackend`]; no ports are offered.  Local
/// services (telnet, SSH, HTTP, BBS, mail exchange over TCP) are
/// fully functional without any backend.
pub struct Unattached;

#[async_trait::async_trait]
impl Connector for Unattached {
    async fn connect(
        &self,
        _local: station::Id,
        remote: station::Id,
        _port: Option<port::Num>,
        _via: &[station::Id],
    ) -> Result<Arc<dyn Adapter>, ConnectError> {
        log::debug!("connect to {remote} refused: no protocol backend attached");
        Err(ConnectError::NoBackend)
    }

    async fn send_ui(
        &self,
        _port: port::Num,
        _src: station::Id,
        dst: station::Id,
        _path: &[station::Id],
        _payload: Bytes,
    ) -> Result<(), ConnectError> {
        log::debug!("UI frame to {dst} dropped: no protocol backend attached");
        Err(ConnectError::NoBackend)
    }

    fn ports(&self) -> BTreeSet<port::Num> {
        BTreeSet::new()
    }

    fn listen(&self, _router: Arc<dyn session::Router>) {
        // No engine, so no session ever arrives.
    }
}

/// Bridge an adapter's inbound data into a [`SessionEvent`] channel.
///
/// Emits `Connected` once, then `Data` per chunk, then
/// `Disconnected` when the conversation ends.  A transitional shim
/// for consumers still structured around event polling; the
/// select-driven rework is tracked in extraction.md phase 6.
pub fn spawn_event_shim(
    adapter: Arc<dyn Adapter>,
) -> tokio::sync::mpsc::Receiver<crate::core::sessions::SessionEvent> {
    use crate::core::sessions::SessionEvent;
    let (event_tx, event_rx) = tokio::sync::mpsc::channel(64);
    tokio::spawn(async move {
        let key = crate::types::keys::SessionKey::default();
        let _ = event_tx.send(SessionEvent::Connected { session_key: key }).await;
        loop {
            match adapter.recv().await {
                Ok(Some(data)) => {
                    if event_tx.send(SessionEvent::Data(data)).await.is_err() {
                        break;
                    }
                }
                Ok(None) | Err(_) => {
                    let _ = event_tx.send(SessionEvent::Disconnected).await;
                    break;
                }
            }
        }
    });
    event_rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unattached_connect_fails_with_no_backend() {
        let c = Unattached;
        let local = station::Id::parse("N0CALL").unwrap();
        let remote = station::Id::parse("W1AW").unwrap();
        match c.connect(local, remote, None, &[]).await {
            Err(err) => assert_eq!(err, ConnectError::NoBackend),
            Ok(_) => panic!("unattached connect should fail"),
        }
    }

    #[tokio::test]
    async fn unattached_send_ui_fails_with_no_backend() {
        let c = Unattached;
        let dst = station::Id::parse("BEACON").unwrap();
        let src = station::Id::parse("N0CALL").unwrap();
        let err = c
            .send_ui(port::Num::new(1).unwrap(), src, dst, &[], Bytes::from_static(b"hi"))
            .await
            .unwrap_err();
        assert_eq!(err, ConnectError::NoBackend);
    }

    #[test]
    fn unattached_offers_no_ports() {
        assert!(Unattached.ports().is_empty());
    }
}
