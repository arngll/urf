// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! RHP WebSocket handler.
//!
//! Runs on the existing axum HTTP server at `/rhp`.

use axum::extract::ws::{Message, WebSocket};
use tokio::time::{Duration, interval};

use crate::core::sessions::SessionEvent;
use std::sync::Arc;

use crate::core::transport::Connector;
use crate::types::station;

use super::session::RhpConnection;
use super::types::*;

/// Paclen for RHP data splitting.
const RHP_PACLEN: usize = 236;

/// Handle a single RHP WebSocket connection.
pub async fn handle_rhp_connection(
    mut ws: WebSocket,
    connector: Arc<dyn Connector>,
    node_id: station::Id,
) {
    let mut conn = RhpConnection::new();
    let mut poll_interval = interval(Duration::from_millis(100));

    loop {
        tokio::select! {
            // Incoming WebSocket messages
            msg = ws.recv() => {
                match msg {
                    Some(Ok(Message::Text(text))) => {
                        let responses = process_ws_message(&text, &mut conn, connector.as_ref(), &node_id).await;
                        for resp in responses {
                            let json = match serde_json::to_string(&resp) {
                                Ok(j) => j,
                                Err(e) => {
                                    log::warn!("RHP: serialize error: {e}");
                                    continue;
                                }
                            };
                            if ws.send(Message::Text(json.into())).await.is_err() {
                                return;
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => {
                        // Disconnect all active sessions
                        conn.disconnect_all();
                        return;
                    }
                    Some(Ok(_)) => {} // Ping/Pong/Binary ignored
                    Some(Err(e)) => {
                        log::debug!("RHP: ws error: {e}");
                        return;
                    }
                }
            }

            // Poll active session events
            _ = poll_interval.tick() => {
                let mut responses = Vec::new();
                let handles: Vec<u32> = conn.handles();

                for h in handles {
                    if let Some(session) = conn.get_session_mut(h) {
                        loop {
                            match session.event_rx.try_recv() {
                                Ok(SessionEvent::Connected { .. }) => {
                                    session.connected = true;
                                    session.seqno += 1;
                                    responses.push(RhpResponse::Status {
                                        seqno: session.seqno,
                                        handle: h,
                                        flags: 2, // connected
                                    });
                                }
                                Ok(SessionEvent::Data(data)) => {
                                    session.seqno += 1;
                                    // Base64 is not used — raw text
                                    let text = String::from_utf8_lossy(&data).to_string();
                                    responses.push(RhpResponse::Recv {
                                        seqno: session.seqno,
                                        handle: h,
                                        data: text,
                                    });
                                }
                                Ok(SessionEvent::Reset(reset)) => {
                                    log::info!("RHP handle {h}: link reset {reset}");
                                }
                                Ok(SessionEvent::Disconnected(_)) | Ok(SessionEvent::ConnectFailed { .. }) => {
                                    session.seqno += 1;
                                    responses.push(RhpResponse::Close {
                                        seqno: session.seqno,
                                        handle: h,
                                    });
                                }
                                Err(_) => break,
                            }
                        }
                    }
                }

                // Remove disconnected sessions
                let to_remove: Vec<u32> = conn.handles().into_iter().filter(|h| {
                    responses.iter().any(|r| matches!(r, RhpResponse::Close { handle, .. } if handle == h))
                }).collect();
                for h in to_remove {
                    conn.remove_session(h);
                }

                for resp in responses {
                    let json = match serde_json::to_string(&resp) {
                        Ok(j) => j,
                        Err(_) => continue,
                    };
                    if ws.send(Message::Text(json.into())).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

/// Process a single WebSocket text message (JSON request).
async fn process_ws_message(
    text: &str,
    conn: &mut RhpConnection,
    connector: &dyn Connector,
    node_id: &station::Id,
) -> Vec<RhpResponse> {
    let req: RhpRequest = match serde_json::from_str(text) {
        Ok(r) => r,
        Err(e) => {
            log::debug!("RHP: bad JSON: {e}");
            return Vec::new();
        }
    };

    match req {
        RhpRequest::Open { id, local, remote, .. } => {
            let local = if local.is_empty() {
                node_id.clone()
            } else {
                match station::Id::parse(&local) {
                    Ok(id) => id,
                    Err(e) => {
                        return vec![RhpResponse::open_err(id, ERR_NO_RESOURCE, &e.to_string())];
                    }
                }
            };
            let remote_id = match station::Id::parse(&remote) {
                Ok(id) => id,
                Err(e) => {
                    return vec![RhpResponse::open_err(id, ERR_NO_RESOURCE, &e.to_string())];
                }
            };

            match connector
                .connect(crate::core::transport::Endpoint::Netrom {
                    dst: remote_id.clone(),
                    user: local.clone(),
                })
                .await
            {
                Ok(established) => {
                    let adapter = established.adapter;
                    let event_rx = crate::core::transport::spawn_event_shim(adapter.clone());
                    let h = conn.open_session(adapter, event_rx, local, remote_id);
                    vec![RhpResponse::open_ok(id, h)]
                }
                Err(e) => {
                    vec![RhpResponse::open_err(id, ERR_NO_RESOURCE, &e.to_string())]
                }
            }
        }

        RhpRequest::Send { id, handle: h, data } => {
            if let Some(session) = conn.get_session(h) {
                // Split data into paclen chunks
                let bytes = data.as_bytes();
                let mut ok = true;
                for chunk in bytes.chunks(RHP_PACLEN) {
                    if session.adapter.send(bytes::Bytes::from(chunk.to_vec())).await.is_err() {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    return vec![RhpResponse::send_err(id, h, ERR_NO_RESOURCE, "send failed")];
                }
                vec![RhpResponse::send_ok(id, h)]
            } else {
                vec![RhpResponse::send_err(id, h, ERR_INVALID_HANDLE, "invalid handle")]
            }
        }

        RhpRequest::Close { id, handle: h } => {
            if let Some(session) = conn.remove_session(h) {
                session.adapter.disconnect();
                vec![RhpResponse::close_ok(id, h)]
            } else {
                vec![RhpResponse::close_err(id, h, ERR_INVALID_HANDLE, "invalid handle")]
            }
        }

        RhpRequest::Status { handle: h } => {
            if let Some(session) = conn.get_session(h) {
                vec![RhpResponse::Status {
                    seqno: session.seqno,
                    handle: h,
                    flags: if session.connected { 2 } else { 0 },
                }]
            } else {
                vec![RhpResponse::Status { seqno: 0, handle: h, flags: 0 }]
            }
        }

        RhpRequest::Keepalive => {
            vec![RhpResponse::KeepaliveReply]
        }
    }
}
