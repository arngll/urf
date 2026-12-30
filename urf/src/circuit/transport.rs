// SPDX-License-Identifier: ISC

//! Transport adapter: the interface between transport and session.
//!
//! Design: [session-wiring](/docs/stationd/design/session-wiring.md)
//!
//! A [`Circuit`] is created by the transport (an in-memory pair, or
//! packetd's gRPC stream).  The session owns it and calls `send`/`recv`
//! on it.
//!
//! - `recv().await` blocks until data, a reset, a loss or a close arrives
//!   from the wire.
//! - `send().await` blocks until the transport accepts the data, so a slow
//!   link applies backpressure.
//! - `disconnect()` tears down the connection.
//!
//! The implementation owns the internal channels (SPSC in each
//! direction).

use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::far_end::{Input, Octets, Sink, Source, Stream};
use super::gathering::{Gathering, Held};
use super::{Idle, IdleLimit, Output};
use crate::circuit::{Close, Reason, Received, Sent, Size, Terminal};

/// Why a transport operation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// This side called `disconnect`, so nothing further is sent.
    #[error("disconnected")]
    Disconnected,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Ending {
    closed: CancellationToken,
    aborted: CancellationToken,
    close: Arc<OnceLock<Close>>,
}

impl Ending {
    pub(crate) fn disconnect(&self) {
        self.closed.cancel();
    }

    fn abort(&self) {
        self.aborted.cancel();
        self.closed.cancel();
    }

    #[cfg(feature = "full")]
    pub(crate) async fn aborted(&self) {
        self.aborted.cancelled().await;
    }

    pub(crate) fn end(&self, close: Close) {
        let _ = self.close.set(close);
        self.closed.cancel();
    }

    pub(crate) fn closed_as(&self) -> Close {
        self.close.get().cloned().unwrap_or_else(Close::normal)
    }

    pub(crate) async fn next<T>(&self, queue: &mut mpsc::Receiver<T>) -> Option<T> {
        tokio::select! {
            biased;
            () = self.aborted.cancelled() => None,
            queued = queue.recv() => queued,
            () = self.closed.cancelled() => queue.try_recv().ok(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Sender {
    tx: mpsc::Sender<Sent>,
    ending: Ending,
    sent: Arc<AtomicU64>,
}

impl Sender {
    pub fn new(tx: mpsc::Sender<Sent>, closed: CancellationToken) -> Self {
        Self::ending_with(tx, Ending { closed, ..Ending::default() })
    }

    pub(crate) fn ending_with(tx: mpsc::Sender<Sent>, ending: Ending) -> Self {
        Self { tx, ending, sent: Arc::default() }
    }

    /// Send data toward the wire (session → transport).
    ///
    /// Blocks if the transport's input buffer is full (backpressure).
    pub async fn send(&self, data: Bytes) -> Result<(), Error> {
        let length = u64::try_from(data.len()).unwrap_or(u64::MAX);
        self.put(Sent::Data(data)).await?;
        self.sent.fetch_add(length, Ordering::Relaxed);
        Ok(())
    }

    pub async fn set_terminal(&self, terminal: Terminal) -> Result<(), Error> {
        self.put(Sent::Terminal(terminal)).await
    }

    pub async fn flush(&self, written: oneshot::Sender<()>) -> Result<(), Error> {
        self.put(Sent::Flush(written)).await
    }

    pub async fn reset(&self) -> Result<(), Error> {
        self.put(Sent::Reset).await
    }

    async fn put(&self, sent: Sent) -> Result<(), Error> {
        if self.ending.closed.is_cancelled() {
            return Err(Error::Disconnected);
        }
        tokio::select! {
            () = self.ending.closed.cancelled() => Err(Error::Disconnected),
            sent = self.tx.send(sent) => sent.map_err(|_| Error::Disconnected),
        }
    }

    pub async fn unless_given_up<T>(&self, write: impl Future<Output = T>) -> Option<T> {
        unless_long_gone(self.ending.closed.cancelled(), write).await
    }

    #[cfg(feature = "full")]
    pub(crate) fn sent(&self) -> Arc<AtomicU64> {
        self.sent.clone()
    }

    /// Tear down the connection.
    pub fn disconnect(&self) {
        self.ending.disconnect();
    }

    pub async fn leave(&self) {
        self.disconnect();
        self.tx.closed().await;
    }

    pub fn abort(&self) {
        self.ending.abort();
    }

    pub async fn hang_up(
        &self,
        output: Output,
        closed: impl Future<Output = ()>,
        mut last_activity: Instant,
        limit: IdleLimit,
    ) -> Result<(), Idle> {
        self.disconnect();
        let mut closed = pin!(closed);
        let waited = output.unless_idle(&mut last_activity, limit, &mut closed).await;
        if waited.is_err() {
            self.abort();
            closed.await;
        }
        waited
    }

    pub fn close(&self, close: Close) {
        self.ending.end(close);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outgoing {
    pub sent: u64,
    pub accepted: u64,
    pub unsent: u32,
    pub unacknowledged: u32,
    pub resets: u64,
}

impl Outgoing {
    pub fn is_acknowledged(&self) -> bool {
        self.accepted >= self.sent && self.unsent == 0 && self.unacknowledged == 0
    }
}

#[async_trait::async_trait]
pub trait Outbound: Send + Sync {
    async fn outgoing(&self) -> Result<Outgoing, Error>;
}

#[async_trait::async_trait]
pub trait Reader: Send + Sync {
    /// Receive data from the wire (transport → session).
    ///
    /// Returns `Received::Data` when data arrives, `Received::Reset`
    /// when the link under the conversation restarted,
    /// `Received::Closed` when either end or the transport ended the
    /// conversation.
    async fn recv(&mut self) -> Received;

    async fn closed(&mut self) {}

    fn refuse_flushes(&mut self) {}
}

/// A connection between a transport and a session.
///
/// `send` waits while the transport can't keep up and `recv` waits while no
/// data is available, which gives flow control in both directions.
pub struct Circuit {
    sender: Sender,
    reader: Box<dyn Reader>,
    outbound: Option<Arc<dyn Outbound>>,
}

impl Circuit {
    pub fn new(sender: Sender, reader: Box<dyn Reader>) -> Self {
        Self { sender, reader, outbound: None }
    }

    #[must_use]
    pub fn observed_by(self, outbound: Arc<dyn Outbound>) -> Self {
        Self { outbound: Some(outbound), ..self }
    }

    pub fn outbound(&self) -> Option<Arc<dyn Outbound>> {
        self.outbound.clone()
    }

    pub fn output(&self) -> Output {
        Output::of(self.outbound())
    }

    pub async fn send(&self, data: Bytes) -> Result<(), Error> {
        self.sender.send(data).await
    }

    pub async fn recv(&mut self) -> Received {
        self.reader.recv().await
    }

    pub fn disconnect(&self) {
        self.sender.disconnect();
    }

    pub async fn refuse(self, line: Bytes) {
        let _ = self.send(line).await;
        self.disconnect();
    }

    pub async fn closed(&mut self) {
        self.reader.closed().await;
    }

    pub async fn leave(self) {
        let (sender, reader) = self.split();
        drop(reader);
        sender.leave().await;
    }

    pub async fn hang_up(mut self, last_activity: Instant, limit: IdleLimit) -> Result<(), Idle> {
        let output = self.output();
        self.sender.hang_up(output, self.reader.closed(), last_activity, limit).await
    }

    pub fn sender(&self) -> Sender {
        self.sender.clone()
    }

    pub fn split(self) -> (Sender, Box<dyn Reader>) {
        (self.sender, self.reader)
    }
}

const QUIET: Duration = Duration::from_secs(5);
const STALLED: Duration = Duration::from_secs(60);

async fn unless_long_gone<T>(
    gone: impl Future<Output = ()>,
    carrying: impl Future<Output = T>,
) -> Option<T> {
    let long_gone = async {
        gone.await;
        tokio::time::sleep(STALLED).await;
    };
    tokio::select! {
        biased;
        carried = carrying => Some(carried),
        () = long_gone => None,
    }
}

pub struct Pumped {
    pub hung_up: CancellationToken,
    pub exited: CancellationToken,
    pub done: tokio::task::JoinHandle<()>,
    outbound: tokio::task::AbortHandle,
}

impl Pumped {
    pub fn hang_up(&self) {
        self.outbound.abort();
        self.hung_up.cancel();
    }
}

pub fn pump<IO>(circuit: Circuit, io: IO) -> Pumped
where
    IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static,
{
    pump_resized(circuit, io, None, |_| {})
}

pub fn pump_resized<IO>(
    circuit: Circuit,
    io: IO,
    gathering: Option<Gathering>,
    resize: impl Fn(Size) + Send + 'static,
) -> Pumped
where
    IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static,
{
    let (from_io, to_io) = tokio::io::split(io);
    let (sender, reader) = circuit.split();
    let hung_up = CancellationToken::new();
    let exited = CancellationToken::new();
    let to = Stream { to: to_io, resize };
    let outbound = pump_outbound(reader, to, sender.clone(), hung_up.clone(), Broken::default());
    let outbound = tokio::spawn(outbound).abort_handle();
    let from = Octets::new(from_io);
    let held = Held::new(gathering);
    let broken = Broken::default();
    let inbound = pump_inbound(from, sender, held, hung_up.clone(), exited.clone(), broken);
    Pumped { hung_up, exited, done: tokio::spawn(inbound), outbound }
}

pub async fn relay<IO>(circuit: Circuit, io: IO, hung_up: impl Future<Output = ()>)
where
    IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send,
{
    let (from, to) = tokio::io::split(io);
    carry(circuit, Octets::new(from), Stream { to, resize: |_| {} }, hung_up).await;
}

pub async fn carry(
    circuit: Circuit,
    from: impl Source,
    to: impl Sink,
    hung_up: impl Future<Output = ()>,
) {
    let (sender, reader) = circuit.split();
    let broken = Broken::default();
    let over = CancellationToken::new();
    let runs_on = CancellationToken::new();
    let held = Held::new(None);
    let outbound = pump_outbound(reader, to, sender.clone(), over.clone(), broken.clone());
    let inbound = pump_inbound(from, sender.clone(), held, over, runs_on, broken.clone());
    let carrying = async {
        let (mut reader, ()) = tokio::join!(outbound, inbound);
        sender.disconnect();
        reader.closed().await;
    };
    let gone = async {
        tokio::select! {
            () = hung_up => {}
            () = broken.noted.cancelled() => {}
        }
    };
    let mut carrying = pin!(carrying);
    if unless_long_gone(gone, &mut carrying).await.is_none() {
        sender.close(broken.close());
    }
}

#[derive(Clone, Default)]
struct Broken {
    why: Arc<OnceLock<String>>,
    noted: CancellationToken,
}

impl Broken {
    fn note(&self, why: String) {
        let _ = self.why.set(why);
        self.noted.cancel();
    }

    fn close(&self) -> Close {
        match self.why.get() {
            Some(why) => Close { reason: Reason::LinkFailure, detail: why.clone() },
            None => Close::normal(),
        }
    }
}

async fn quiet_after(exited: &CancellationToken) {
    exited.cancelled().await;
    tokio::time::sleep(QUIET).await;
}

async fn pump_inbound(
    mut from: impl Source,
    inbound: Sender,
    mut held: Held,
    hung_up: CancellationToken,
    exited: CancellationToken,
    broken: Broken,
) {
    loop {
        let next = tokio::select! {
            biased;
            () = hung_up.cancelled() => return,
            next = from.next() => next,
            () = held.delay_over() => {
                if send_all(&inbound, held.rest()).await.is_err() {
                    return;
                }
                continue;
            }
            () = quiet_after(&exited) => break,
        };
        let sent = match next {
            Ok(Some(Input::Data(data))) => {
                held.push(&data);
                send_all(&inbound, std::iter::from_fn(|| held.ready())).await
            }
            Ok(Some(Input::Terminal(terminal))) => {
                let sent = send_all(&inbound, held.rest()).await;
                sent.and(inbound.set_terminal(terminal).await)
            }
            Ok(None) => break,
            Err(why) => {
                broken.note(why);
                break;
            }
        };
        if sent.is_err() {
            return;
        }
    }
    if send_all(&inbound, held.rest()).await.is_ok() {
        inbound.close(broken.close());
    }
}

async fn send_all(inbound: &Sender, packets: impl IntoIterator<Item = Bytes>) -> Result<(), Error> {
    for packet in packets {
        inbound.send(packet).await?;
    }
    Ok(())
}

async fn pump_outbound(
    mut reader: Box<dyn Reader>,
    mut to: impl Sink,
    circuit: Sender,
    hung_up: CancellationToken,
    broken: Broken,
) -> Box<dyn Reader> {
    let mut taking = true;
    loop {
        let shown = match reader.recv().await {
            Received::Closed(_) => break,
            Received::Reset(_) | Received::Lost(_) => {
                circuit.disconnect();
                break;
            }
            Received::Data(data) if taking => circuit.unless_given_up(to.show(data)).await,
            Received::Terminal(terminal) if taking => {
                circuit.unless_given_up(to.set_terminal(terminal)).await
            }
            Received::Data(_) | Received::Terminal(_) => continue,
        };
        taking = matches!(shown, Some(Ok(())));
        if !taking {
            reader.refuse_flushes();
        }
        if let Some(Err(why)) = shown {
            broken.note(why);
        }
    }
    if taking {
        let _ = tokio::time::timeout(STALLED, to.finish()).await;
    }
    hung_up.cancel();
    reader
}

/// Create a connected pair of in-memory circuits.
///
/// Bytes sent on one endpoint arrive at the other.  `disconnect()`
/// on either endpoint (or dropping it) ends the conversation: the
/// peer's `recv` returns `Received::Closed` with [`Reason::Normal`]
/// and further `send`s fail with [`Error::Disconnected`].  Used by
/// tests and in-process loopback.
pub fn pair(capacity: usize) -> (Circuit, Circuit) {
    let (a_tx, b_rx) = mpsc::channel(capacity);
    let (b_tx, a_rx) = mpsc::channel(capacity);
    let ending = Ending::default();
    let end = |tx, rx| {
        Circuit::new(
            Sender::ending_with(tx, ending.clone()),
            Box::new(ChannelReader { rx, ending: ending.clone(), refuses_flushes: false }),
        )
    };
    (end(a_tx, a_rx), end(b_tx, b_rx))
}

/// The reading half of an in-memory circuit; see [`pair`].
pub(crate) struct ChannelReader {
    rx: mpsc::Receiver<Sent>,
    ending: Ending,
    refuses_flushes: bool,
}

#[async_trait::async_trait]
impl Reader for ChannelReader {
    async fn recv(&mut self) -> Received {
        loop {
            match self.ending.next(&mut self.rx).await {
                Some(Sent::Data(data)) => return Received::Data(data),
                Some(Sent::Terminal(terminal)) => return Received::Terminal(terminal),
                Some(Sent::Flush(written)) => {
                    if !self.refuses_flushes && !self.ending.closed.is_cancelled() {
                        let _ = written.send(());
                    }
                }
                Some(Sent::Reset) => {}
                None => return Received::Closed(self.ending.closed_as()),
            }
        }
    }

    fn refuse_flushes(&mut self) {
        self.refuses_flushes = true;
    }
}

impl Drop for ChannelReader {
    fn drop(&mut self) {
        self.ending.disconnect();
    }
}

/// Take the complete lines off the front of `held`, each without its
/// terminator, which is any byte in `ends`.  What follows the last
/// terminator stays in `held` for the next read.  Empty lines are dropped,
/// so CR LF ends one line, not two.
pub fn lines(held: &mut Vec<u8>, ends: &[u8]) -> Vec<Vec<u8>> {
    std::iter::from_fn(|| line(held, ends)).collect()
}

pub fn line(held: &mut Vec<u8>, ends: &[u8]) -> Option<Vec<u8>> {
    let crlf = ends.contains(&b'\r') && ends.contains(&b'\n');
    while let Some(end) = held.iter().position(|b| ends.contains(b)) {
        let taken = if crlf && held[end] == b'\r' && held.get(end + 1) == Some(&b'\n') {
            end + 1
        } else {
            end
        };
        let mut line: Vec<u8> = held.drain(..=taken).collect();
        line.truncate(end);
        if !line.is_empty() {
            return Some(line);
        }
    }
    None
}

#[cfg(test)]
mod channel_adapter_tests {
    use std::future::pending;
    use std::time::Duration;

    use super::*;
    use crate::circuit::testing::{OnePacketEvery, Scripted};
    use crate::circuit::{Loss, Reset, ResetReason};

    const LIMIT: Duration = Duration::from_secs(300);

    #[tokio::test]
    async fn hanging_up_an_in_memory_circuit_ends_it_for_the_far_end_after_what_was_sent() {
        let (near, mut far) = pair(4);
        near.send(Bytes::from_static(b"73")).await.unwrap();
        assert_eq!(near.hang_up(Instant::now(), IdleLimit::After(LIMIT)).await, Ok(()));
        assert_eq!(far.recv().await, Received::Data(Bytes::from_static(b"73")));
        assert_eq!(far.recv().await, Received::Closed(Close::normal()));
    }

    #[tokio::test(start_paused = true)]
    async fn what_is_not_finished_a_minute_after_the_caller_has_gone_is_given_up() {
        let began = Instant::now();
        let gone = tokio::time::sleep(Duration::from_secs(600));
        assert_eq!(unless_long_gone(gone, pending::<()>()).await, None);
        assert_eq!(began.elapsed().as_secs(), 660);
    }

    #[tokio::test(start_paused = true)]
    async fn what_is_finished_within_a_minute_of_the_caller_going_is_not_given_up() {
        let carrying = async {
            tokio::time::sleep(Duration::from_secs(59)).await;
            "73"
        };
        assert_eq!(unless_long_gone(std::future::ready(()), carrying).await, Some("73"));
    }

    #[tokio::test]
    async fn what_was_sent_before_hanging_up_is_still_read() {
        let (a, mut b) = pair(4);
        a.send(Bytes::from_static(b"goodbye")).await.unwrap();
        a.disconnect();
        assert_eq!(b.recv().await, Received::Data(Bytes::from_static(b"goodbye")));
        assert_eq!(b.recv().await, Received::Closed(Close::normal()));
    }

    #[tokio::test]
    async fn an_abort_ends_an_in_memory_circuit_without_what_was_still_queued() {
        let (a, mut b) = pair(4);
        a.send(Bytes::from_static(b"unread")).await.unwrap();
        a.sender().abort();
        assert_eq!(b.recv().await, Received::Closed(Close::normal()));
        assert_eq!(a.send(Bytes::from_static(b"x")).await, Err(Error::Disconnected));
    }

    #[tokio::test]
    async fn an_in_memory_peer_reads_a_terminal_change_between_the_data_around_it() {
        let (mut a, mut b) = pair(4);
        a.send(Bytes::from_static(b"one")).await.unwrap();
        a.sender().set_terminal(Terminal::Binary(true)).await.unwrap();
        a.send(Bytes::from_static(b"two")).await.unwrap();
        assert_eq!(b.recv().await, Received::Data(Bytes::from_static(b"one")));
        assert_eq!(b.recv().await, Received::Terminal(Terminal::Binary(true)));
        assert_eq!(b.recv().await, Received::Data(Bytes::from_static(b"two")));
        b.sender().set_terminal(Terminal::LocalEcho(true)).await.unwrap();
        assert_eq!(a.recv().await, Received::Terminal(Terminal::LocalEcho(true)));
    }

    #[tokio::test]
    async fn pair_delivers_both_directions() {
        let (mut a, mut b) = pair(4);
        a.send(Bytes::from_static(b"ping")).await.unwrap();
        assert_eq!(b.recv().await, Received::Data(Bytes::from_static(b"ping")));
        b.send(Bytes::from_static(b"pong")).await.unwrap();
        assert_eq!(a.recv().await, Received::Data(Bytes::from_static(b"pong")));
    }

    #[tokio::test]
    async fn disconnect_ends_conversation() {
        let (a, mut b) = pair(4);
        a.disconnect();
        assert_eq!(b.recv().await, Received::Closed(Close::normal()));
        assert_eq!(a.send(Bytes::from_static(b"x")).await, Err(Error::Disconnected));
    }

    #[tokio::test]
    async fn a_pair_closed_for_a_reason_reads_as_that_reason_after_what_was_sent() {
        let (a, mut b) = pair(4);
        a.send(Bytes::from_static(b"last")).await.unwrap();
        let failed = Close { reason: Reason::LinkFailure, detail: "connection reset".to_owned() };
        a.sender().close(failed.clone());
        a.sender().close(Close::normal());
        assert_eq!(b.recv().await, Received::Data(Bytes::from_static(b"last")));
        assert_eq!(b.recv().await, Received::Closed(failed));
        assert_eq!(a.send(Bytes::from_static(b"x")).await, Err(Error::Disconnected));
    }

    async fn asked_to_flush(circuit: &Circuit) -> oneshot::Receiver<()> {
        let (written, flushed) = oneshot::channel();
        circuit.sender().flush(written).await.unwrap();
        flushed
    }

    #[tokio::test]
    async fn a_flush_is_answered_when_the_reader_comes_back_after_what_was_sent_before_it() {
        let (a, mut b) = pair(4);
        a.send(Bytes::from_static(b"one")).await.unwrap();
        let mut flushed = asked_to_flush(&a).await;
        a.send(Bytes::from_static(b"two")).await.unwrap();
        assert_eq!(b.recv().await, Received::Data(Bytes::from_static(b"one")));
        assert_eq!(flushed.try_recv(), Err(oneshot::error::TryRecvError::Empty));
        assert_eq!(b.recv().await, Received::Data(Bytes::from_static(b"two")));
        assert_eq!(flushed.await, Ok(()));
    }

    #[tokio::test]
    async fn a_flush_fails_when_the_far_end_goes_with_data_unread() {
        let (a, b) = pair(4);
        a.send(Bytes::from_static(b"one")).await.unwrap();
        let flushed = asked_to_flush(&a).await;
        drop(b);
        assert!(flushed.await.is_err());
        let (written, _flushed) = oneshot::channel();
        assert_eq!(a.sender().flush(written).await, Err(Error::Disconnected));
    }

    #[tokio::test]
    async fn a_flush_fails_when_the_circuit_ends_before_what_was_sent_is_read() {
        let (a, mut b) = pair(4);
        a.send(Bytes::from_static(b"one")).await.unwrap();
        let flushed = asked_to_flush(&a).await;
        b.disconnect();
        assert_eq!(b.recv().await, Received::Data(Bytes::from_static(b"one")));
        assert_eq!(b.recv().await, Received::Closed(Close::normal()));
        assert!(flushed.await.is_err());
    }

    fn over_a_queue(room: usize) -> (Circuit, mpsc::Receiver<Sent>, mpsc::Sender<Received>) {
        let (sent, to_send) = mpsc::channel(room);
        let (script, scripted) = mpsc::channel(4);
        let sender = Sender::new(sent, CancellationToken::new());
        (Circuit::new(sender, Box::new(Scripted(scripted))), to_send, script)
    }

    fn queued(to_send: &mut mpsc::Receiver<Sent>) -> Vec<String> {
        let sent = std::iter::from_fn(|| to_send.try_recv().ok());
        sent.map(|sent| match sent {
            Sent::Data(data) => data.escape_ascii().to_string(),
            Sent::Flush(_) => "flush".to_owned(),
            other => panic!("{other:?}"),
        })
        .collect()
    }

    async fn reads_nothing(circuit: &mut Circuit) {
        let read = tokio::time::timeout(Duration::from_secs(1), circuit.recv()).await;
        assert!(read.is_err(), "{read:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_read_flushes_what_was_sent_since_the_last_flush_and_only_once() {
        let (mut circuit, mut to_send, _script) = over_a_queue(8);
        reads_nothing(&mut circuit).await;
        assert_eq!(queued(&mut to_send), Vec::<String>::new());
        for text in ["name", "? "] {
            circuit.send(text.into()).await.unwrap();
        }
        reads_nothing(&mut circuit).await;
        reads_nothing(&mut circuit).await;
        assert_eq!(queued(&mut to_send), ["name", "? ", "flush"]);
        circuit.sender().send("call? ".into()).await.unwrap();
        reads_nothing(&mut circuit).await;
        assert_eq!(queued(&mut to_send), ["call? ", "flush"]);
    }

    #[tokio::test(start_paused = true)]
    async fn what_has_already_arrived_is_read_without_a_flush() {
        let (mut circuit, mut to_send, script) = over_a_queue(8);
        circuit.send("FF".into()).await.unwrap();
        script.send(Received::Data("FQ".into())).await.unwrap();
        assert_eq!(circuit.recv().await, Received::Data("FQ".into()));
        assert_eq!(queued(&mut to_send), ["FF"]);
        reads_nothing(&mut circuit).await;
        assert_eq!(queued(&mut to_send), ["flush"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_flush_that_finds_no_room_does_not_hold_up_a_read_and_is_asked_for_by_the_next() {
        let (mut circuit, mut to_send, script) = over_a_queue(1);
        circuit.send("one".into()).await.unwrap();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            script.send(Received::Data("two".into())).await.unwrap();
            script.closed().await;
        });
        assert_eq!(circuit.recv().await, Received::Data("two".into()));
        assert_eq!(queued(&mut to_send), ["one"]);
        reads_nothing(&mut circuit).await;
        assert_eq!(queued(&mut to_send), ["flush"]);
    }

    struct Failing;

    impl tokio::io::AsyncRead for Failing {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Err(std::io::ErrorKind::ConnectionReset.into()))
        }
    }

    impl tokio::io::AsyncWrite for Failing {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            std::task::Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }

        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn a_pumped_stream_that_fails_ends_its_circuit_as_a_link_failure() {
        let (ours, mut theirs) = pair(4);
        pump(ours, Failing);
        assert_eq!(
            theirs.recv().await,
            Received::Closed(Close {
                reason: Reason::LinkFailure,
                detail: "connection reset".to_owned()
            })
        );
    }

    #[tokio::test]
    async fn what_was_read_before_a_pumped_stream_fails_is_sent_before_the_circuit_ends() {
        use tokio::io::AsyncReadExt;
        let (ours, mut theirs) = pair(4);
        let output = tokio::io::join((&b"73"[..]).chain(Failing), tokio::io::sink());
        pump(ours, output);
        assert_eq!(theirs.recv().await, Received::Data(Bytes::from_static(b"73")));
        assert_eq!(
            theirs.recv().await,
            Received::Closed(Close {
                reason: Reason::LinkFailure,
                detail: "connection reset".to_owned()
            })
        );
    }

    #[tokio::test]
    async fn a_pump_hangs_up_when_its_circuit_closes_and_then_stops_reading_its_stream() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (ours, theirs) = pair(4);
        let (near, mut far) = tokio::io::duplex(64);
        let pumped = pump(ours, near);
        drop(theirs);
        pumped.hung_up.cancelled().await;
        let mut rest = Vec::new();
        assert_eq!(far.read_to_end(&mut rest).await.unwrap(), 0);
        pumped.done.await.unwrap();
        assert!(far.write_all(b"unread").await.is_err());
    }

    async fn said(circuit: &mut Circuit, between: Duration) -> (Vec<u8>, Close) {
        let mut heard = Vec::new();
        loop {
            tokio::time::sleep(between).await;
            match circuit.recv().await {
                Received::Data(data) => heard.extend_from_slice(&data),
                Received::Closed(close) => return (heard, close),
                other => panic!("{other:?}"),
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn what_an_exited_program_wrote_is_sent_however_slowly_the_circuit_takes_it() {
        use tokio::io::AsyncWriteExt;
        let written: Vec<u8> = (0..80 * 1024_u32).map(|n| n.to_le_bytes()[0]).collect();
        let (ours, mut theirs) = pair(1);
        let (near, mut far) = tokio::io::duplex(written.len());
        far.write_all(&written).await.unwrap();
        let pumped = pump(ours, near);
        pumped.exited.cancel();
        let (heard, close) = said(&mut theirs, Duration::from_secs(60)).await;
        assert!(heard == written, "{} of {} bytes", heard.len(), written.len());
        assert_eq!(close, Close::normal());
    }

    #[tokio::test(start_paused = true)]
    async fn a_stream_left_open_and_quiet_by_an_exited_program_is_let_go() {
        let (ours, mut theirs) = pair(4);
        let (near, _held) = tokio::io::duplex(64);
        let pumped = pump(ours, near);
        let started = tokio::time::Instant::now();
        pumped.exited.cancel();
        assert_eq!(said(&mut theirs, Duration::ZERO).await, (vec![], Close::normal()));
        assert_eq!(started.elapsed().as_secs(), QUIET.as_secs());
    }

    struct Shut;

    impl tokio::io::AsyncWrite for Shut {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            std::task::Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into()))
        }

        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }

        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_stream_that_takes_no_more_is_still_read_to_its_end() {
        use tokio::io::AsyncWriteExt;
        let (ours, mut theirs) = pair(4);
        let (near, mut far) = tokio::io::duplex(64);
        let _pumped = pump(ours, tokio::io::join(near, Shut));
        theirs.send(Bytes::from_static(b"late")).await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        far.write_all(b"73").await.unwrap();
        drop(far);
        assert_eq!(said(&mut theirs, Duration::ZERO).await, (b"73".to_vec(), Close::normal()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_flush_waits_until_a_pumped_stream_has_taken_what_was_sent() {
        use tokio::io::AsyncReadExt;
        let (ours, theirs) = pair(4);
        let (near, mut far) = tokio::io::duplex(1);
        let _pumped = pump(ours, near);
        theirs.send(Bytes::from_static(b"73")).await.unwrap();
        let mut flushed = asked_to_flush(&theirs).await;
        assert!(tokio::time::timeout(Duration::from_secs(1), &mut flushed).await.is_err());
        let mut taken = [0; 2];
        far.read_exact(&mut taken).await.unwrap();
        assert_eq!(&taken, b"73");
        assert_eq!(flushed.await, Ok(()));
    }

    #[tokio::test]
    async fn a_flush_fails_once_a_pumped_stream_takes_no_more() {
        let (ours, theirs) = pair(4);
        let (near, _far) = tokio::io::duplex(64);
        let _pumped = pump(ours, tokio::io::join(near, Shut));
        theirs.send(Bytes::from_static(b"lost")).await.unwrap();
        assert!(asked_to_flush(&theirs).await.await.is_err());
    }

    #[tokio::test]
    async fn a_pump_told_to_hang_up_lets_go_of_a_stream_that_takes_no_more() {
        use tokio::io::AsyncReadExt;
        let (ours, theirs) = pair(4);
        let (near, mut far) = tokio::io::duplex(1);
        let pumped = pump(ours, near);
        theirs.send(Bytes::from_static(b"more than it holds")).await.unwrap();
        let mut first = [0];
        far.read_exact(&mut first).await.unwrap();
        assert_eq!(&first, b"m");
        pumped.hang_up();
        pumped.done.await.unwrap();
        let mut rest = Vec::new();
        tokio::time::timeout(Duration::from_secs(20), far.read_to_end(&mut rest))
            .await
            .unwrap()
            .unwrap();
        assert!(rest.len() <= 1, "{rest:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_pump_gives_up_a_stream_that_takes_nothing_for_a_minute_after_its_circuit_closes() {
        let (ours, theirs) = pair(4);
        let (near, _far) = tokio::io::duplex(1);
        let pumped = pump(ours, near);
        theirs.send(Bytes::from_static(b"73")).await.unwrap();
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert!(!pumped.hung_up.is_cancelled());
        let closed = tokio::time::Instant::now();
        drop(theirs);
        pumped.hung_up.cancelled().await;
        assert_eq!(closed.elapsed().as_secs(), 60);
    }

    #[tokio::test(start_paused = true)]
    async fn a_relay_goes_on_with_output_while_its_circuit_has_no_room_for_input() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (ours, mut theirs) = pair(1);
        let (near, far) = tokio::io::duplex(1);
        tokio::spawn(relay(ours, near, pending()));
        let (mut hears, mut types) = tokio::io::split(far);
        let typing = tokio::spawn(async move { types.write_all(b"typed ahead").await });
        tokio::time::sleep(Duration::from_secs(1)).await;
        theirs.send(Bytes::from_static(b"73")).await.unwrap();
        let flushed = asked_to_flush(&theirs).await;
        let mut heard = [0; 2];
        hears.read_exact(&mut heard).await.unwrap();
        assert_eq!(&heard, b"73");
        assert_eq!(flushed.await, Ok(()));
        let mut typed = Vec::new();
        while typed.len() < 11 {
            match theirs.recv().await {
                Received::Data(data) => typed.extend_from_slice(&data),
                other => panic!("{other:?} after {typed:?}"),
            }
        }
        assert_eq!(typed, b"typed ahead");
        typing.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_relay_writes_what_was_sent_before_its_circuit_closed_however_slowly_it_is_taken() {
        use tokio::io::AsyncReadExt;
        let (ours, theirs) = pair(8);
        let (near, mut far) = tokio::io::duplex(1);
        let relaying = tokio::spawn(relay(ours, near, pending()));
        for sent in [b"one ", b"two ", b"end."] {
            theirs.send(Bytes::from_static(sent)).await.unwrap();
        }
        drop(theirs);
        let mut heard = Vec::new();
        loop {
            tokio::time::sleep(Duration::from_secs(10)).await;
            let mut next = [0];
            if far.read(&mut next).await.unwrap() == 0 {
                break;
            }
            heard.extend_from_slice(&next);
        }
        assert_eq!(heard, b"one two end.");
        relaying.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_relay_ends_a_minute_after_its_far_end_that_takes_nothing_stops_sending() {
        let (ours, mut theirs) = pair(4);
        let (near, _far) = tokio::io::duplex(1);
        let gone = tokio::io::join(tokio::io::empty(), near);
        theirs.send(Bytes::from_static(b"73")).await.unwrap();
        let began = tokio::time::Instant::now();
        relay(ours, gone, pending()).await;
        assert_eq!(began.elapsed().as_secs(), 60);
        assert_eq!(theirs.recv().await, Received::Closed(Close::normal()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_relay_that_cannot_write_ends_after_a_minute_as_a_broken_link() {
        use tokio::io::AsyncWriteExt;
        let (ours, mut theirs) = pair(4);
        let (near, mut far) = tokio::io::duplex(64);
        theirs.send(Bytes::from_static(b"lost")).await.unwrap();
        let relaying = tokio::spawn(relay(ours, tokio::io::join(near, Shut), pending()));
        let began = tokio::time::Instant::now();
        tokio::time::sleep(Duration::from_secs(1)).await;
        far.write_all(b"73").await.unwrap();
        assert_eq!(theirs.recv().await, Received::Data(Bytes::from_static(b"73")));
        let relayed = tokio::time::timeout(Duration::from_secs(600), relaying).await;
        relayed.expect("the relay ends").unwrap();
        assert_eq!(began.elapsed().as_secs(), 60);
        let broken = Close { reason: Reason::LinkFailure, detail: "broken pipe".to_owned() };
        assert_eq!(theirs.recv().await, Received::Closed(broken));
    }

    struct Clearing(tokio::sync::oneshot::Receiver<()>);

    #[async_trait::async_trait]
    impl Reader for Clearing {
        async fn recv(&mut self) -> Received {
            Received::Closed(Close::normal())
        }

        async fn closed(&mut self) {
            let _ = (&mut self.0).await;
        }
    }

    fn from_packetd(received: Vec<Received>) -> (Circuit, CancellationToken) {
        let (script, scripted) = mpsc::channel(8);
        for next in received {
            script.try_send(next).unwrap();
        }
        tokio::spawn(async move { script.closed().await });
        let closed = CancellationToken::new();
        let (sent, mut to_send) = mpsc::channel(8);
        tokio::spawn(async move { while to_send.recv().await.is_some() {} });
        let sender = Sender::new(sent, closed.clone());
        (Circuit::new(sender, Box::new(Scripted(scripted))), closed)
    }

    fn with_a_gap(gap: Received) -> Vec<Received> {
        let data = |text| Received::Data(Bytes::from_static(text));
        vec![data(b"before"), gap, data(b"after")]
    }

    fn gaps() -> [Received; 2] {
        let reset = Reset { reason: ResetReason::Remote, detail: String::new() };
        [Received::Reset(reset), Received::Lost(Loss::Reassembly)]
    }

    #[tokio::test(start_paused = true)]
    async fn a_relayed_program_reads_end_of_file_where_its_circuit_was_reset_or_lost_data() {
        use tokio::io::AsyncReadExt;
        for gap in gaps() {
            let (circuit, closed) = from_packetd(with_a_gap(gap.clone()));
            let (near, mut far) = tokio::io::duplex(64);
            let relaying = tokio::spawn(relay(circuit, near, pending()));
            let mut read = Vec::new();
            let reading = tokio::time::timeout(LIMIT, far.read_to_end(&mut read)).await;
            reading.expect("the program reads end of file").unwrap();
            assert_eq!(read, b"before", "{gap:?}");
            assert!(closed.is_cancelled(), "{gap:?}");
            relaying.await.unwrap();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_pumped_program_reads_end_of_file_where_its_circuit_was_reset_or_lost_data() {
        use tokio::io::AsyncReadExt;
        for gap in gaps() {
            let (circuit, closed) = from_packetd(with_a_gap(gap.clone()));
            let (near, mut far) = tokio::io::duplex(64);
            let pumped = pump(circuit, near);
            let mut read = Vec::new();
            let reading = tokio::time::timeout(LIMIT, far.read_to_end(&mut read)).await;
            reading.expect("the program reads end of file").unwrap();
            assert_eq!(read, b"before", "{gap:?}");
            assert!(closed.is_cancelled(), "{gap:?}");
            assert!(pumped.hung_up.is_cancelled(), "{gap:?}");
        }
    }

    struct HungUp {
        waited: Result<(), Idle>,
        seconds: u64,
        aborted: bool,
    }

    async fn hung_up_over(outbound: OnePacketEvery, clears_after: Option<Duration>) -> HungUp {
        let (cleared, clearing) = oneshot::channel();
        let (sent, _to_send) = mpsc::channel(1);
        let ending = Ending::default();
        let sender = Sender::ending_with(sent, ending.clone());
        let circuit =
            Circuit::new(sender, Box::new(Clearing(clearing))).observed_by(Arc::new(outbound));
        let far_end = ending.clone();
        tokio::spawn(async move {
            far_end.closed.cancelled().await;
            match clears_after {
                Some(taken) => tokio::time::sleep(taken).await,
                None => far_end.aborted.cancelled().await,
            }
            cleared.send(()).unwrap();
        });
        let began = Instant::now();
        let waited = circuit.hang_up(began, IdleLimit::After(LIMIT)).await;
        let seconds = began.elapsed().as_secs();
        HungUp { waited, seconds, aborted: ending.aborted.is_cancelled() }
    }

    fn a_packet_every(seconds: u64) -> OnePacketEvery {
        let interval = Duration::from_secs(seconds);
        OnePacketEvery { interval, packets: 10, began: Instant::now() }
    }

    #[tokio::test(start_paused = true)]
    async fn a_circuit_whose_far_end_takes_nothing_is_aborted_at_the_limit() {
        let HungUp { waited, seconds, aborted } = hung_up_over(a_packet_every(86_400), None).await;
        assert_eq!((waited, seconds, aborted), (Err(Idle(LIMIT)), 300, true));
    }

    #[tokio::test(start_paused = true)]
    async fn a_circuit_whose_far_end_takes_everything_slowly_is_disconnected_in_order() {
        let taken = Some(Duration::from_secs(600));
        let HungUp { waited, seconds, aborted } = hung_up_over(a_packet_every(60), taken).await;
        assert_eq!((waited, seconds, aborted), (Ok(()), 600, false));
    }

    #[tokio::test(start_paused = true)]
    async fn a_relay_waits_until_its_circuit_has_been_cleared() {
        let (cleared, clearing) = oneshot::channel();
        let (sent, _to_send) = mpsc::channel(1);
        let closed = CancellationToken::new();
        let circuit = Circuit::new(Sender::new(sent, closed.clone()), Box::new(Clearing(clearing)));
        let relaying = tokio::spawn(relay(circuit, tokio::io::duplex(1).0, pending()));
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(closed.is_cancelled());
        assert!(!relaying.is_finished());
        cleared.send(()).unwrap();
        relaying.await.unwrap();
    }

    #[tokio::test]
    async fn a_pumped_stream_that_ends_ends_its_circuit_as_normal() {
        let (ours, mut theirs) = pair(4);
        pump(ours, tokio::io::join(tokio::io::empty(), tokio::io::sink()));
        assert_eq!(theirs.recv().await, Received::Closed(Close::normal()));
    }

    #[tokio::test]
    async fn dropped_peer_reads_as_clean_disconnect() {
        let (a, mut b) = pair(4);
        drop(a);
        assert_eq!(b.recv().await, Received::Closed(Close::normal()));
    }

    #[test]
    fn a_read_gives_up_only_whole_lines() {
        let mut held = b"/who\rhal".to_vec();
        assert_eq!(lines(&mut held, b"\r\n"), vec![b"/who".to_vec()]);
        assert_eq!(held, b"hal", "the rest waits for the end of its line");

        held.extend_from_slice(b"f\nboth\r\n");
        assert_eq!(lines(&mut held, b"\r\n"), vec![b"half".to_vec(), b"both".to_vec()]);
        assert!(held.is_empty(), "an empty line between terminators says nothing");

        let mut frames = b"one\rtwo\nstill".to_vec();
        assert_eq!(lines(&mut frames, b"\r"), vec![b"one".to_vec()]);
        assert_eq!(frames, b"two\nstill", "only the ends named end a line");
    }

    #[test]
    fn a_line_ended_by_cr_lf_takes_its_lf_and_leaves_what_follows() {
        let mut held = b"F> 5A\r\n\x01\x10title".to_vec();
        assert_eq!(line(&mut held, b"\r\n"), Some(b"F> 5A".to_vec()));
        assert_eq!(held, b"\x01\x10title");

        let mut held = b"\r\n\r\nFS +\r\n".to_vec();
        assert_eq!(line(&mut held, b"\r\n"), Some(b"FS +".to_vec()));
        assert!(held.is_empty());

        let mut held = b"one\r\ntwo\r".to_vec();
        assert_eq!(lines(&mut held, b"\r"), vec![b"one".to_vec(), b"\ntwo".to_vec()]);
    }
}
