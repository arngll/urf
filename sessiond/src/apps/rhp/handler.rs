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
    let response = match req {
        RhpRequest::Open { id, port, local, remote } => {
            open(Opening { id, port, local, remote }, conn, events, connector, node_id).await
        }
        RhpRequest::Send { id, handle, data } => send(id, handle, data.as_bytes(), conn).await,
        RhpRequest::Close { id, handle } => {
            events.remove(&handle);
            match conn.remove_session(handle) {
                Some(session) => {
                    session.sender.disconnect();
                    RhpResponse::close_ok(id, handle)
                }
                None => {
                    RhpResponse::close_err(id, handle, ErrCode::InvalidHandle, "invalid handle")
                }
            }
        }
        RhpRequest::Status { handle } => match conn.get_session(handle) {
            Some(session) => RhpResponse::Status {
                seqno: session.seqno,
                handle,
                flags: if session.connected {
                    StatusFlags::CONNECTED
                } else {
                    StatusFlags::empty()
                },
            },
            None => RhpResponse::Status { seqno: 0, handle, flags: StatusFlags::empty() },
        },
        RhpRequest::Keepalive => RhpResponse::KeepaliveReply,
    };
    vec![response]
}

fn endpoint_for(
    port: u32,
    local: &station::Id,
    remote: &station::Id,
    connector: &dyn Connector,
) -> Result<Endpoint, String> {
    let Some(num) = u16::try_from(port).ok().and_then(port::Num::new) else {
        return Ok(Endpoint::Netrom { dst: remote.clone(), user: local.clone() });
    };
    let name = connector
        .ports()
        .get(&num)
        .map(|offered| offered.name.clone())
        .ok_or_else(|| format!("no port {port}"))?;
    Ok(Endpoint::Ax25 {
        port: Some(name),
        dst: remote.clone(),
        via: Vec::new(),
        src: local.clone(),
    })
}

struct Opening {
    id: u32,
    port: u32,
    local: String,
    remote: String,
}

async fn open(
    Opening { id, port, local, remote }: Opening,
    conn: &mut RhpConnection,
    events: &mut StreamMap<u32, ReceiverStream<SessionEvent>>,
    connector: &dyn Connector,
    node_id: &station::Id,
) -> RhpResponse {
    let bad = |what: String| RhpResponse::open_err(id, ErrCode::BadParameter, &what);
    let parsed = |text: &str| station::Id::parse(text).map_err(|e| e.to_string());
    let local = if local.is_empty() { Ok(node_id.clone()) } else { parsed(&local) };
    let (local, remote) = match (local, parsed(&remote)) {
        (Ok(local), Ok(remote)) => (local, remote),
        (Err(e), _) | (_, Err(e)) => return bad(e),
    };
    if conn.is_open(&local, &remote) {
        return RhpResponse::open_err(
            id,
            ErrCode::AlreadyOpen,
            &format!("{local} to {remote} is already open"),
        );
    }
    let endpoint = match endpoint_for(port, &local, &remote, connector) {
        Ok(endpoint) => endpoint,
        Err(what) => return bad(what),
    };
    match connector.connect(endpoint).await {
        Ok(established) => {
            let (sender, reader) = established.circuit.split();
            let h = conn.open_session(sender, local, remote);
            events.insert(h, ReceiverStream::new(spawn_event_shim(reader)));
            RhpResponse::open_ok(id, h)
        }
        Err(e) => RhpResponse::open_err(id, ErrCode::NoResource, &e.to_string()),
    }
}

async fn send(id: u32, handle: u32, data: &[u8], conn: &RhpConnection) -> RhpResponse {
    let Some(session) = conn.get_session(handle) else {
        return RhpResponse::send_err(id, handle, ErrCode::InvalidHandle, "invalid handle");
    };
    for chunk in data.chunks(RHP_PACLEN) {
        if session.sender.send(bytes::Bytes::copy_from_slice(chunk)).await.is_err() {
            return RhpResponse::send_err(id, handle, ErrCode::NoResource, "send failed");
        }
    }
    RhpResponse::send_ok(id, handle)
}
