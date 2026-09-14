// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! One circuit, as an [`Adapter`] over its own gRPC stream.
//!
//! Design: [session-interface](/docs/design/session-interface.md)
//!
//! A circuit is a stream of its own, for that circuit's data and
//! nothing else, and each stream has its own flow-control window.
//! [`Circuit`] holds that stream directly: `recv` reads the
//! `tonic::Streaming` where the session reads, and `send` puts bytes
//! on a bounded channel that *is* the request stream.  No task drains
//! either direction into a queue, because the window is the
//! backpressure the engine turns into RNR on a link or a choke on a
//! NET/ROM circuit, and a queue of our own would answer the engine on
//! the session's behalf and hide it.
//!
//! `Connect` and `Accept` differ only in the message that opens the
//! stream, so [`FromClient`] names the two shapes the client sends
//! after that and [`requests`] builds either.

use bytes::Bytes;
use futures_util::Stream;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tonic::Streaming;
use usession::{
    Close, CloseReason, Disconnect, Established, FromEngine, Inbound, Outbound, from_engine,
    inbound, outbound,
};

use crate::core::transport::ConnectError;
use crate::protocol::transport::{self, Adapter, Error, Received};

/// Bytes a circuit holds ahead of the engine's window.
///
/// Deliberately small: the flow control that matters is the engine's
/// per-circuit window.  A deep queue here would take bytes the engine
/// has not agreed to receive and lose the backpressure with them.
pub(crate) const QUEUE: usize = 4;

/// What the client sends on a circuit stream once it is open.
///
/// `Connect` and `Accept` open with different first messages — an
/// endpoint and a take — but from then they are the same circuit, so
/// the data and the disconnect are the same shape in each.
pub(crate) trait FromClient: Send + 'static {
    /// Bytes for the far end.
    fn data(bytes: Bytes) -> Self;
    /// usrv is done with the circuit.
    fn disconnect() -> Self;
}

impl FromClient for Outbound {
    fn data(bytes: Bytes) -> Self {
        Self { message: Some(outbound::Message::Data(bytes.into())) }
    }

    fn disconnect() -> Self {
        Self { message: Some(outbound::Message::Disconnect(Disconnect {})) }
    }
}

impl FromClient for Inbound {
    fn data(bytes: Bytes) -> Self {
        Self { message: Some(inbound::Message::Data(bytes.into())) }
    }

    fn disconnect() -> Self {
        Self { message: Some(inbound::Message::Disconnect(Disconnect {})) }
    }
}

/// Where a circuit's request stream is in its life.
enum Phase<M> {
    /// The message that asks for the circuit has not been sent.
    Opening(M),
    /// The circuit is open for data.
    Open,
    /// The disconnect has been sent; nothing follows it.
    Done,
}

/// The client's half of a circuit stream.
///
/// `first` asks for the circuit — an endpoint to connect to, or a
/// listener to take from.  After it come the bytes the session sends,
/// and then, when the session is done or the [`Circuit`] is dropped,
/// one `Disconnect` and the end of the stream.
pub(crate) fn requests<M: FromClient>(
    first: M,
    rx: mpsc::Receiver<Bytes>,
    closed: CancellationToken,
) -> impl Stream<Item = M> + Send + 'static {
    futures_util::stream::unfold(
        (Phase::Opening(first), rx, closed),
        |(phase, mut rx, closed)| async move {
            match phase {
                Phase::Opening(first) => Some((first, (Phase::Open, rx, closed))),
                Phase::Open => {
                    // Both arms are cancel-safe, and what is queued
                    // goes out ahead of the disconnect, so nothing
                    // sent is lost.
                    let next = tokio::select! {
                        biased;
                        data = rx.recv() => data,
                        () = closed.cancelled() => None,
                    };
                    match next {
                        Some(data) => Some((M::data(data), (Phase::Open, rx, closed))),
                        None => Some((M::disconnect(), (Phase::Done, rx, closed))),
                    }
                }
                Phase::Done => None,
            }
        },
    )
}

/// Wait for the engine to say whether the circuit is open.
///
/// The interface makes the first message on a circuit stream
/// `Established` or `Failed`, so anything else, and the stream ending
/// instead, is the engine failing to answer.
pub(crate) async fn opened(
    stream: &mut Streaming<FromEngine>,
) -> Result<Established, ConnectError> {
    match stream.message().await {
        Ok(Some(FromEngine { message: Some(from_engine::Message::Established(e)) })) => Ok(e),
        Ok(Some(FromEngine { message: Some(from_engine::Message::Failed(f)) })) => {
            Err(ConnectError::from(&f))
        }
        Ok(Some(_)) => Err(ConnectError::Failed(
            "the engine sent a circuit's data before opening it".to_owned(),
        )),
        Ok(None) => {
            Err(ConnectError::Failed("the engine ended the stream without answering".to_owned()))
        }
        Err(status) => Err(ConnectError::Failed(status.message().to_owned())),
    }
}

/// One circuit in the engine, as the session sees it.
pub(crate) struct Circuit {
    /// Bytes on their way to the engine, ahead of its window.
    tx: mpsc::Sender<Bytes>,
    /// The engine's half of the stream, read where the session reads.
    from_engine: tokio::sync::Mutex<Streaming<FromEngine>>,
    /// Set when usrv is done with the circuit.
    closed: CancellationToken,
}

impl Circuit {
    /// Take over a stream the engine has established.
    pub(crate) fn new(
        tx: mpsc::Sender<Bytes>,
        from_engine: Streaming<FromEngine>,
        closed: CancellationToken,
    ) -> Self {
        Self { tx, from_engine: tokio::sync::Mutex::new(from_engine), closed }
    }
}

#[async_trait::async_trait]
impl Adapter for Circuit {
    async fn send(&self, data: Bytes) -> Result<(), Error> {
        if self.closed.is_cancelled() {
            return Err(Error::Disconnected);
        }
        tokio::select! {
            () = self.closed.cancelled() => Err(Error::Disconnected),
            sent = self.tx.send(data) => sent.map_err(|_| Error::Disconnected),
        }
    }

    async fn recv(&self) -> Result<Received, Error> {
        let mut stream = self.from_engine.lock().await;
        let next = tokio::select! {
            () = self.closed.cancelled() => return Err(Error::Disconnected),
            next = stream.message() => next,
        };
        Ok(match next {
            Ok(Some(FromEngine { message: Some(from_engine::Message::Data(data)) })) => {
                Received::Data(Bytes::from(data))
            }
            Ok(Some(FromEngine { message: Some(from_engine::Message::Reset(reset)) })) => {
                match transport::Reset::try_from(&reset) {
                    Ok(reset) => Received::Reset(reset),
                    Err(why) => engine_failed(why.to_string()),
                }
            }
            Ok(Some(FromEngine { message: Some(from_engine::Message::Close(close)) })) => {
                ended(&close)
            }
            Ok(Some(_)) => {
                engine_failed("the engine reopened a circuit that was already open".to_owned())
            }
            // The interface ends a circuit with Close, so a stream that
            // just stops has lost the engine rather than the far end.
            Ok(None) => engine_failed("the stream ended without a close".to_owned()),
            Err(status) => engine_failed(status.message().to_owned()),
        })
    }

    fn disconnect(&self) {
        self.closed.cancel();
    }
}

/// What a `Close` means to the session that was reading.
fn ended(close: &Close) -> Received {
    let reason = CloseReason::try_from(close.reason).unwrap_or(CloseReason::Unspecified);
    if close.detail.is_empty() {
        log::info!("the engine closed a circuit: {}", reason.as_str_name());
    } else {
        log::info!("the engine closed a circuit: {} ({})", reason.as_str_name(), close.detail);
    }
    let reason = match reason {
        CloseReason::Normal | CloseReason::Unspecified => transport::Reason::Normal,
        CloseReason::RemoteBusy => transport::Reason::RemoteBusy,
        CloseReason::Timeout => transport::Reason::Timeout,
        CloseReason::LinkFailure => transport::Reason::LinkFailure,
        CloseReason::EngineShutdown => transport::Reason::EngineShutdown,
    };
    Received::Closed(transport::Close { reason, detail: close.detail.clone() })
}

fn engine_failed(detail: String) -> Received {
    log::warn!("circuit stream failed: {detail}");
    Received::Closed(transport::Close { reason: transport::Reason::EngineFailure, detail })
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;

    #[tokio::test]
    async fn what_a_session_wrote_before_hanging_up_goes_out_ahead_of_the_disconnect() {
        let (tx, rx) = mpsc::channel(QUEUE);
        let closed = CancellationToken::new();
        let first = Outbound { message: Some(outbound::Message::Disconnect(Disconnect {})) };
        let stream = requests(first, rx, closed.clone());

        tx.send(Bytes::from_static(b"body")).await.unwrap();
        tx.send(Bytes::from_static(b"FQ\r")).await.unwrap();
        closed.cancel();

        let sent: Vec<Outbound> = stream.collect().await;
        let messages: Vec<_> = sent.iter().skip(1).map(|m| m.message.clone().unwrap()).collect();
        assert_eq!(
            messages,
            vec![
                outbound::Message::Data(b"body".to_vec()),
                outbound::Message::Data(b"FQ\r".to_vec()),
                outbound::Message::Disconnect(Disconnect {}),
            ]
        );
    }
}
