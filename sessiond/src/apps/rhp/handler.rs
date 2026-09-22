// SPDX-License-Identifier: MIT

//! RHP WebSocket handler.
//!
//! Runs on the existing axum HTTP server at `/rhp`.

use axum::extract::ws::{Message, WebSocket};
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::{StreamExt, StreamMap};

use crate::core::sessions::SessionEvent;
use std::sync::Arc;

use crate::core::transport::{Connector, Endpoint, spawn_event_shim};
use crate::types::{port, station};

use super::session::RhpConnection;
use super::types::*;

/// Paclen for RHP data splitting.
const RHP_PACLEN: usize = 236;

/// Handle a single RHP WebSocket connection.
pub(crate) async fn handle_rhp_connection(
    mut ws: WebSocket,
    connector: Arc<dyn Connector>,
    node_id: station::Id,
) {
    let mut conn = RhpConnection::new();
    let mut events: StreamMap<u32, ReceiverStream<SessionEvent>> = StreamMap::new();

    loop {
        let responses = tokio::select! {
            msg = ws.recv() => match msg {
                Some(Ok(Message::Text(text))) => {
                    process_ws_message(&text, &mut conn, &mut events, connector.as_ref(), &node_id)
                        .await
                }
                Some(Ok(Message::Close(_))) | None => {
                    conn.disconnect_all();
                    return;
                }
                Some(Ok(Message::Binary(_) | Message::Ping(_) | Message::Pong(_))) => Vec::new(),
                Some(Err(e)) => {
                    log::debug!("RHP: ws error: {e}");
                    return;
                }
            },
            Some((handle, event)) = events.next(), if !events.is_empty() => {
                conn.event(handle, event)
            }
        };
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
}

/// Process a single WebSocket text message (JSON request).
async fn process_ws_message(
    text: &str,
    conn: &mut RhpConnection,
    events: &mut StreamMap<u32, ReceiverStream<SessionEvent>>,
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
        RhpRequest::Open { id, port, local, remote } => {
            let local = if local.is_empty() {
                node_id.clone()
            } else {
                match station::Id::parse(&local) {
                    Ok(id) => id,
                    Err(e) => {
                        return vec![RhpResponse::open_err(id, ERR_BAD_PARAMETER, &e.to_string())];
                    }
                }
            };
            let remote = match station::Id::parse(&remote) {
                Ok(id) => id,
                Err(e) => {
                    return vec![RhpResponse::open_err(id, ERR_BAD_PARAMETER, &e.to_string())];
                }
            };
            if conn.is_open(&local, &remote) {
                return vec![RhpResponse::open_err(
                    id,
                    ERR_ALREADY_OPEN,
                    &format!("{local} to {remote} is already open"),
                )];
            }
            let endpoint = match u16::try_from(port).ok().and_then(port::Num::new) {
                None => Endpoint::Netrom { dst: remote.clone(), user: local.clone() },
                Some(num) => match connector.ports().get(&num) {
                    Some(offered) => Endpoint::Ax25 {
                        port: Some(offered.name.clone()),
                        dst: remote.clone(),
                        via: Vec::new(),
                        src: local.clone(),
                    },
                    None => {
                        return vec![RhpResponse::open_err(
                            id,
                            ERR_BAD_PARAMETER,
                            &format!("no port {port}"),
                        )];
                    }
                },
            };

            match connector.connect(endpoint).await {
                Ok(established) => {
                    let (sender, reader) = established.circuit.split();
                    let h = conn.open_session(sender, local, remote);
                    events.insert(h, ReceiverStream::new(spawn_event_shim(reader)));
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
                    if session.sender.send(bytes::Bytes::from(chunk.to_vec())).await.is_err() {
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
            events.remove(&h);
            if let Some(session) = conn.remove_session(h) {
                session.sender.disconnect();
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
                    flags: if session.connected { CONNECTED } else { 0 },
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
