// SPDX-License-Identifier: ISC

//! One circuit's reading half, a [`Reader`] over its own gRPC stream.
//!
//! Design: [session-interface](/docs/sessiond/design/session-interface.md)
//!
//! A circuit is a stream of its own, for that circuit's data and
//! nothing else, and each stream has its own flow-control window.
//! [`Stream`] holds that stream directly: `recv` reads the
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
use futures_util::StreamExt as _;
use packet_api::{
    Close, Disconnect, Established, FromEngine, Inbound, Outbound, from_engine, inbound, outbound,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tonic::{Status, Streaming};

use crate::circuit::{self, Error, Reader, Received, Sent, Terminal};
use crate::transport::EngineError;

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
    fn binary(binary: bool) -> Self;
}

impl FromClient for Outbound {
    fn data(bytes: Bytes) -> Self {
        Self { message: Some(outbound::Message::Data(bytes.into())) }
    }

    fn disconnect() -> Self {
        Self { message: Some(outbound::Message::Disconnect(Disconnect {})) }
    }

    fn binary(binary: bool) -> Self {
        Self { message: Some(outbound::Message::Binary(binary)) }
    }
}

impl FromClient for Inbound {
    fn data(bytes: Bytes) -> Self {
        Self { message: Some(inbound::Message::Data(bytes.into())) }
    }

    fn disconnect() -> Self {
        Self { message: Some(inbound::Message::Disconnect(Disconnect {})) }
    }

    fn binary(binary: bool) -> Self {
        Self { message: Some(inbound::Message::Binary(binary)) }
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
    rx: mpsc::Receiver<Sent>,
    closed: CancellationToken,
) -> impl futures_util::Stream<Item = M> + Send + 'static {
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

async fn next_request<M: FromClient>(
    rx: &mut mpsc::Receiver<Sent>,
    closed: &CancellationToken,
) -> (Option<M>, Phase<M>) {
    // Both arms are cancel-safe, and what is queued
    // goes out ahead of the disconnect, so nothing
    // sent is lost.
    let next = tokio::select! {
        biased;
        data = rx.recv() => data,
        () = closed.cancelled() => None,
    };
    match next {
        Some(Sent::Data(data)) => (Some(M::data(data)), Phase::Open),
        Some(Sent::Terminal(Terminal::Binary(binary))) => (Some(M::binary(binary)), Phase::Open),
        Some(Sent::Terminal(Terminal::LocalEcho(_))) => (None, Phase::Open),
        None => (Some(M::disconnect()), Phase::Done),
    }
}

/// Wait for the engine to say whether the circuit is open.
///
/// The interface makes the first message on a circuit stream
/// `Established` or `Failed`, so anything else, and the stream ending
/// instead, is the engine failing to answer.
pub(crate) async fn opened(stream: &mut Streaming<FromEngine>) -> Result<Established, EngineError> {
    match stream.message().await {
        Ok(Some(FromEngine { message: Some(from_engine::Message::Established(e)) })) => Ok(e),
        Ok(Some(FromEngine { message: Some(from_engine::Message::Failed(f)) })) => {
            Err(EngineError::from(&f))
        }
        Ok(Some(_)) => Err(EngineError::Failed(
            "the engine sent a circuit's data before opening it".to_owned(),
        )),
        Ok(None) => {
            Err(EngineError::Failed("the engine ended the stream without answering".to_owned()))
        }
        Err(status) => Err(EngineError::Failed(status.message().to_owned())),
    }
}

/// One circuit in the engine, as the session reads it.
pub(crate) struct Stream {
    /// The engine's half of the stream, read where the session reads.
    from_engine: mpsc::Receiver<Result<FromEngine, Status>>,
    asks: mpsc::Sender<()>,
    /// Set when usrv is done with the circuit.
    closed: CancellationToken,
}

impl Stream {
    /// Take over a stream the engine has established.
    pub(crate) fn new(from_engine: Streaming<FromEngine>, closed: CancellationToken) -> Self {
        let (asks, asked) = mpsc::channel(1);
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(relay(from_engine, asked, tx));
        Self { asks, from_engine: rx, closed }
    }

    async fn ask(&mut self) -> Result<Option<Result<FromEngine, Status>>, Error> {
        match self.from_engine.try_recv() {
            Err(mpsc::error::TryRecvError::Empty) => {
                let _ = self.asks.try_send(());
                tokio::select! {
                    () = self.closed.cancelled() => Err(Error::Disconnected),
                    next = self.from_engine.recv() => Ok(next),
                }
            }
            waiting => Ok(waiting.ok()),
        }
    }
}

#[async_trait::async_trait]
impl Reader for Stream {
    async fn recv(&mut self) -> Result<Received, Error> {
        Ok(received(self.ask().await?))
    }
}

fn received(next: Option<Result<FromEngine, Status>>) -> Received {
    match next {
        Some(Ok(FromEngine { message: Some(from_engine::Message::Data(data)) })) => {
            Received::Data(Bytes::from(data))
        }
        Some(Ok(FromEngine { message: Some(from_engine::Message::Reset(reset)) })) => {
            match circuit::Reset::try_from(&reset) {
                Ok(reset) => Received::Reset(reset),
                Err(why) => engine_failed(why.to_string()),
            }
        }
        Some(Ok(FromEngine { message: Some(from_engine::Message::Loss(loss)) })) => {
            match circuit::Loss::try_from(&loss) {
                Ok(loss) => Received::Lost(loss),
                Err(why) => engine_failed(why.to_string()),
            }
        }
        Some(Ok(FromEngine { message: Some(from_engine::Message::Close(close)) })) => ended(&close),
        Some(Ok(FromEngine { message: Some(from_engine::Message::LocalEcho(echoes)) })) => {
            Received::Terminal(Terminal::LocalEcho(echoes))
        }
        Some(Ok(_)) => {
            engine_failed("the engine reopened a circuit that was already open".to_owned())
        }
        // The interface ends a circuit with Close, so a stream that
        // just stops has lost the engine rather than the far end.
        None => engine_failed("the stream ended without a close".to_owned()),
        Some(Err(status)) => engine_failed(status.message().to_owned()),
    }
}

pub(super) async fn relay(
    mut from_engine: Streaming<FromEngine>,
    mut asked: mpsc::Receiver<()>,
    tx: mpsc::Sender<Result<FromEngine, Status>>,
) {
    while asked.recv().await.is_some() {
        let Some(next) = from_engine.message().await.transpose() else {
            return;
        };
        let _ = tx.send(next).await;
    }
    while let Ok(Some(_)) = from_engine.message().await {}
}

/// What a `Close` means to the session that was reading.
fn ended(close: &Close) -> Received {
    match circuit::Close::try_from(close) {
        Ok(close) => {
            log::info!("the engine closed a circuit: {close}");
            Received::Closed(close)
        }
        Err(why) => engine_failed(why.to_string()),
    }
}

fn engine_failed(detail: String) -> Received {
    log::warn!("circuit stream failed: {detail}");
    Received::Closed(circuit::Close { reason: circuit::Reason::EngineFailure, detail })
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

        tx.send(Sent::Data(Bytes::from_static(b"body"))).await.unwrap();
        tx.send(Sent::Data(Bytes::from_static(b"FQ\r"))).await.unwrap();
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

    #[tokio::test]
    async fn a_switch_to_binary_goes_out_between_the_data_around_it() {
        let (tx, rx) = mpsc::channel(QUEUE);
        let closed = CancellationToken::new();
        let first = Inbound {
            message: Some(inbound::Message::Take(packet_api::Take {
                listener: 1,
                paclen: None,
                report_outstanding: false,
            })),
        };
        let stream = requests(first, rx, closed.clone());

        tx.send(Sent::Data(Bytes::from_static(b"BIN\r"))).await.unwrap();
        tx.send(Sent::Terminal(Terminal::Binary(true))).await.unwrap();
        tx.send(Sent::Terminal(Terminal::LocalEcho(true))).await.unwrap();
        tx.send(Sent::Data(Bytes::from_static(b"\xff\x08"))).await.unwrap();
        closed.cancel();

        let sent: Vec<Inbound> = stream.collect().await;
        let messages: Vec<_> = sent.iter().skip(1).map(|m| m.message.clone().unwrap()).collect();
        assert_eq!(
            messages,
            vec![
                inbound::Message::Data(b"BIN\r".to_vec()),
                inbound::Message::Binary(true),
                inbound::Message::Data(b"\xff\x08".to_vec()),
                inbound::Message::Disconnect(Disconnect {}),
            ]
        );
    }

    #[test]
    fn the_callers_terminal_taking_up_its_echo_is_read_as_local_echo() {
        let echoes = FromEngine { message: Some(from_engine::Message::LocalEcho(true)) };
        assert_eq!(received(Some(Ok(echoes))), Received::Terminal(Terminal::LocalEcho(true)));
        let stops = FromEngine { message: Some(from_engine::Message::LocalEcho(false)) };
        assert_eq!(received(Some(Ok(stops))), Received::Terminal(Terminal::LocalEcho(false)));
    }

    #[test]
    fn a_close_with_no_reason_is_the_engine_failing() {
        let close = Close { reason: 0, detail: "gone".to_owned() };
        assert_eq!(
            ended(&close),
            Received::Closed(circuit::Close {
                reason: circuit::Reason::EngineFailure,
                detail: "the engine named no close reason".to_owned(),
            })
        );
    }

    #[test]
    fn a_close_with_an_unknown_reason_is_the_engine_failing() {
        let close = Close { reason: 99, detail: "gone".to_owned() };
        assert_eq!(
            ended(&close),
            Received::Closed(circuit::Close {
                reason: circuit::Reason::EngineFailure,
                detail: "the engine named close reason 99, which is not one".to_owned(),
            })
        );
    }
}
