// SPDX-License-Identifier: ISC

//! RHP WebSocket handler.
//!
//! Runs on the existing axum HTTP server at `/rhp`.

use std::collections::BTreeSet;
use std::pin::Pin;

use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, Stream};
use tokio::sync::mpsc;
use tokio_stream::{StreamExt, StreamMap};

use urf::circuit::Reader;
use urf::transport::endpoint_for;
use urf::types::circuit::Received;
use urf::types::port;
use urf::types::station;

use super::session::RhpConnection;
use super::types::*;
use crate::session::Caller;
use crate::session::call::{Calls, Refused};

/// Paclen for RHP data splitting.
const RHP_PACLEN: usize = 236;

/// Handle a single RHP WebSocket connection.
pub(crate) async fn handle_rhp_connection(ws: WebSocket, calls: Calls, caller: Caller) {
    let (mut sink, mut stream) = futures_util::StreamExt::split(ws);
    let (requests, heard) = mpsc::channel(QUEUE);
    let (answers, mut responses) = mpsc::channel(QUEUE);
    let conversing = tokio::spawn(converse(heard, answers, calls, caller));
    loop {
        tokio::select! {
            msg = stream.next() => match msg {
                Some(Ok(Message::Text(text))) => {
                    if requests.send(text.to_string()).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Binary(_) | Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(_))) | None => break,
                Some(Err(e)) => {
                    log::debug!("RHP: ws error: {e}");
                    break;
                }
            },
            Some(resp) = responses.recv() => {
                if !answered(&mut sink, &resp).await {
                    break;
                }
            }
        }
    }
    drop(requests);
    let _ = conversing.await;
}

const QUEUE: usize = 16;

async fn answered(
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    resp: &RhpResponse,
) -> bool {
    let json = match serde_json::to_string(resp) {
        Ok(j) => j,
        Err(e) => {
            log::warn!("RHP: serialize error: {e}");
            return true;
        }
    };
    sink.send(Message::Text(json.into())).await.is_ok()
}

struct Placed {
    id: u32,
    local: station::Id,
    remote: station::Id,
    placed: Result<urf::transport::Established, String>,
}

type Events = StreamMap<u32, Pin<Box<dyn Stream<Item = Received> + Send>>>;

fn received(reader: Box<dyn Reader>) -> Pin<Box<dyn Stream<Item = Received> + Send>> {
    Box::pin(futures_util::stream::unfold(Some(reader), |reader| async move {
        let mut reader = reader?;
        let received = reader.recv().await.ok()?;
        let open = !matches!(received, Received::Closed(_));
        Some((received, open.then_some(reader)))
    }))
}

impl From<&Refused> for ErrCode {
    fn from(refused: &Refused) -> Self {
        match refused {
            Refused::OwnCallsign(_) => Self::BadParameter,
            Refused::NotProved(_) | Refused::NoPacketd => Self::NoResource,
        }
    }
}

async fn converse(
    mut requests: mpsc::Receiver<String>,
    responses: mpsc::Sender<RhpResponse>,
    calls: Calls,
    caller: Caller,
) {
    let mut conn = RhpConnection::new();
    let mut events: Events = StreamMap::new();
    let (reports, mut placed) = mpsc::channel::<Placed>(QUEUE);
    let mut calling = BTreeSet::new();
    loop {
        let answers = tokio::select! {
            text = requests.recv() => match text {
                Some(text) => {
                    let asked = Asked { conn: &mut conn, events: &mut events, calling: &mut calling };
                    process_ws_message(&text, asked, &calls, &caller, &reports).await
                }
                None => {
                    conn.disconnect_all();
                    return;
                }
            },
            Some(call) = placed.recv() => {
                calling.remove(&(call.local, call.remote));
                opened(call, &mut conn, &mut events)
            }
            Some((handle, received)) = events.next(), if !events.is_empty() => {
                conn.event(handle, received)
            }
        };
        for answer in answers {
            if responses.send(answer).await.is_err() {
                return;
            }
        }
    }
}

fn opened(
    Placed { id, local, remote, placed }: Placed,
    conn: &mut RhpConnection,
    events: &mut Events,
) -> Vec<RhpResponse> {
    match placed {
        Ok(established) => {
            let (sender, reader) = established.circuit.split();
            let h = conn.open_session(sender, local, remote);
            events.insert(h, received(reader));
            let mut answers = vec![RhpResponse::open_ok(id, h)];
            answers.extend(conn.connected(h));
            answers
        }
        Err(e) => vec![RhpResponse::open_err(id, ErrCode::NoResource, &e)],
    }
}

struct Asked<'a> {
    conn: &'a mut RhpConnection,
    events: &'a mut Events,
    calling: &'a mut BTreeSet<(station::Id, station::Id)>,
}

/// Process a single WebSocket text message (JSON request).
async fn process_ws_message(
    text: &str,
    asked: Asked<'_>,
    calls: &Calls,
    caller: &Caller,
    reports: &mpsc::Sender<Placed>,
) -> Vec<RhpResponse> {
    let req: RhpRequest = match serde_json::from_str(text) {
        Ok(r) => r,
        Err(e) => {
            log::debug!("RHP: bad JSON: {e}");
            return Vec::new();
        }
    };
    let Asked { conn, events, calling } = asked;
    let response = match req {
        RhpRequest::Open { id, port, local, remote } => {
            let opening = Opening { id, port, local, remote };
            match open(opening, conn, calling, calls, caller, reports) {
                Some(refused) => refused,
                None => return Vec::new(),
            }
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

struct Opening {
    id: u32,
    port: u32,
    local: String,
    remote: String,
}

fn open(
    Opening { id, port, local, remote }: Opening,
    conn: &RhpConnection,
    calling: &mut BTreeSet<(station::Id, station::Id)>,
    calls: &Calls,
    caller: &Caller,
    reports: &mpsc::Sender<Placed>,
) -> Option<RhpResponse> {
    let bad = |what: String| RhpResponse::open_err(id, ErrCode::BadParameter, &what);
    let parsed = |text: &str| station::Id::parse(text).map_err(|e| e.to_string());
    let local = if local.is_empty() { Ok(caller.id) } else { parsed(&local) };
    let (local, remote) = match (local, parsed(&remote)) {
        (Ok(local), Ok(remote)) => (local, remote),
        (Err(e), _) | (_, Err(e)) => return Some(bad(e)),
    };
    if local.callsign() != caller.id.callsign() {
        return Some(bad(format!("{local} is not {}", caller.id.callsign())));
    }
    if conn.is_open(&local, &remote) || calling.contains(&(local, remote)) {
        return Some(RhpResponse::open_err(
            id,
            ErrCode::AlreadyOpen,
            &format!("{local} to {remote} is already open"),
        ));
    }
    let placing = match calls.permitted(&Caller { id: local, ..caller.clone() }) {
        Ok(placing) => placing,
        Err(refused) => {
            return Some(RhpResponse::open_err(id, ErrCode::from(&refused), &refused.to_string()));
        }
    };
    let port = u16::try_from(port).ok().and_then(port::Num::new);
    let endpoint = match endpoint_for(&placing.ports(), port, &placing.src(), &remote) {
        Ok(endpoint) => endpoint,
        Err(what) => return Some(bad(what.to_string())),
    };
    calling.insert((local, remote));
    let reports = reports.clone();
    tokio::spawn(async move {
        let placed = placing.connect(endpoint).await.map_err(|e| e.to_string());
        let _ = reports.send(Placed { id, local, remote, placed }).await;
    });
    None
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

#[cfg(test)]
mod tests;
