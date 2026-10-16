// SPDX-License-Identifier: ISC

use std::sync::Arc;

use futures_util::StreamExt as _;
use terminal_api::v1;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{Client, wire};
use crate::circuit::{Circuit, Error, Reader, Received, Sender, Sent, Terminal};
use crate::config::services::Name;
use crate::transport::Router;

const QUEUE: usize = 4;

pub(super) async fn answer(
    mut client: Client,
    listener: v1::Listener,
    service: Name,
    router: Arc<dyn Router>,
) -> tonic::Status {
    let mut offers = match client.calls(v1::CallsRequest { listener: Some(listener) }).await {
        Ok(reply) => reply.into_inner(),
        Err(status) => return status,
    };
    loop {
        match offers.message().await {
            Ok(Some(offered)) => arrived(&client, offered, &service, &router).await,
            Ok(None) => return tonic::Status::unavailable("sessiond ended the calls"),
            Err(status) => return status,
        }
    }
}

async fn arrived(client: &Client, offered: v1::Offered, service: &Name, router: &Arc<dyn Router>) {
    let circuit = match attach(client.clone(), offered.session.clone()).await {
        Ok(circuit) => circuit,
        Err(status) => {
            log::warn!("session {} cannot be attached: {}", offered.number, status.message());
            return;
        }
    };
    match wire::info(&offered, service) {
        Ok(info) => {
            log::info!("{} called {}", info.remote, info.local);
            router.route(info, circuit).await;
        }
        Err(e) => {
            log::warn!("session {} cannot be answered: {e}", offered.number);
            circuit.disconnect();
        }
    }
}

async fn attach(
    mut client: Client,
    session: Option<v1::Session>,
) -> Result<Circuit, tonic::Status> {
    let (tx, rx) = mpsc::channel(QUEUE);
    let closed = CancellationToken::new();
    let first =
        v1::AttachUp { message: Some(v1::attach_up::Message::Attach(v1::Attach { session })) };
    let mut events = client.attach(requests(first, rx, closed.clone())).await?.into_inner();
    match events.message().await? {
        Some(v1::SessionEvent { event: Some(v1::session_event::Event::Attached(_)) }) => {}
        _ => return Err(tonic::Status::internal("sessiond did not answer Attached first")),
    }
    let (relayed, from_sessiond) = mpsc::channel(1);
    tokio::spawn(relay(events, relayed));
    Ok(Circuit::new(Sender::new(tx, closed.clone()), Box::new(Events { from_sessiond, closed })))
}

enum Phase {
    Opening(v1::AttachUp),
    Open,
    Done,
}

fn up(message: v1::attach_up::Message) -> v1::AttachUp {
    v1::AttachUp { message: Some(message) }
}

fn requests(
    first: v1::AttachUp,
    rx: mpsc::Receiver<Sent>,
    closed: CancellationToken,
) -> impl futures_util::Stream<Item = v1::AttachUp> + Send + 'static {
    futures_util::stream::unfold(
        (Phase::Opening(first), rx, closed),
        |(phase, mut rx, closed)| async move {
            match phase {
                Phase::Opening(first) => Some((Some(first), (Phase::Open, rx, closed))),
                Phase::Open => {
                    let (message, phase) = next_request(&mut rx, &closed).await;
                    Some((message, (phase, rx, closed)))
                }
                Phase::Done => None,
            }
        },
    )
    .filter_map(std::future::ready)
}

async fn next_request(
    rx: &mut mpsc::Receiver<Sent>,
    closed: &CancellationToken,
) -> (Option<v1::AttachUp>, Phase) {
    use v1::attach_up::Message;
    let next = tokio::select! {
        biased;
        sent = rx.recv() => sent,
        () = closed.cancelled() => None,
    };
    match next {
        Some(Sent::Data(data)) => (Some(up(Message::Data(data.into()))), Phase::Open),
        Some(Sent::Terminal(Terminal::Binary(binary))) => {
            (Some(up(Message::Binary(binary))), Phase::Open)
        }
        Some(Sent::Terminal(Terminal::LocalEcho(_))) => (None, Phase::Open),
        None => (Some(up(Message::Disconnect(v1::Disconnect {}))), Phase::Done),
    }
}

async fn relay(
    mut events: tonic::Streaming<v1::SessionEvent>,
    relayed: mpsc::Sender<Option<Result<v1::SessionEvent, tonic::Status>>>,
) {
    loop {
        let next = events.message().await.transpose();
        let ended = !matches!(next, Some(Ok(_)));
        if relayed.send(next).await.is_err() || ended {
            return;
        }
    }
}

struct Events {
    from_sessiond: mpsc::Receiver<Option<Result<v1::SessionEvent, tonic::Status>>>,
    closed: CancellationToken,
}

#[async_trait::async_trait]
impl Reader for Events {
    async fn recv(&mut self) -> Result<Received, Error> {
        loop {
            let next = tokio::select! {
                () = self.closed.cancelled() => return Err(Error::Disconnected),
                next = self.from_sessiond.recv() => next.flatten(),
            };
            if let Some(received) = wire::received(next) {
                return Ok(received);
            }
        }
    }
}
