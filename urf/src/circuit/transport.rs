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

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::gathering::{Gathering, Held};
use crate::circuit::{Close, Reason, Received, Sent, Size, Terminal};

/// Why a transport operation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// This side called `disconnect`, so nothing further is sent or read.
    #[error("disconnected")]
    Disconnected,
}

#[cfg(feature = "full")]
pub(crate) async fn next_sent(
    rx: &mut mpsc::Receiver<Sent>,
    closed: &CancellationToken,
) -> Option<Sent> {
    tokio::select! {
        biased;
        sent = rx.recv() => sent,
        () = closed.cancelled() => None,
    }
}

#[derive(Debug, Clone)]
pub struct Sender {
    tx: mpsc::Sender<Sent>,
    closed: CancellationToken,
    ended: Arc<OnceLock<Close>>,
    sent: Arc<AtomicU64>,
}

impl Sender {
    pub fn new(tx: mpsc::Sender<Sent>, closed: CancellationToken) -> Self {
        Self { tx, closed, ended: Arc::default(), sent: Arc::default() }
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

    async fn put(&self, sent: Sent) -> Result<(), Error> {
        if self.closed.is_cancelled() {
            return Err(Error::Disconnected);
        }
        tokio::select! {
            () = self.closed.cancelled() => Err(Error::Disconnected),
            sent = self.tx.send(sent) => sent.map_err(|_| Error::Disconnected),
        }
    }

    #[cfg(feature = "full")]
    pub(crate) fn sent(&self) -> Arc<AtomicU64> {
        self.sent.clone()
    }

    #[cfg(feature = "full")]
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.is_cancelled() || self.tx.is_closed()
    }

    /// Tear down the connection.
    pub fn disconnect(&self) {
        self.closed.cancel();
    }

    pub fn close(&self, close: Close) {
        let _ = self.ended.set(close);
        self.closed.cancel();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outgoing {
    pub sent: u64,
    pub accepted: u64,
    pub unsent: u32,
    pub unacknowledged: u32,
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
    /// Returns `Ok(Received::Data)` when data arrives, `Ok(Received::Reset)`
    /// when the link under the conversation restarted,
    /// `Ok(Received::Closed)` when the far end or the transport ended the
    /// conversation, and `Err` when this side disconnected.
    async fn recv(&mut self) -> Result<Received, Error>;

    async fn closed(&mut self) {}
}

/// A connection between a transport and a session.
///
/// `send` waits while the transport can't keep up and `recv` waits while no
/// data is available, which gives flow control in both directions.
pub struct Circuit {
    sender: Sender,
    reader: Box<dyn Reader>,
}

impl Circuit {
    pub fn new(sender: Sender, reader: Box<dyn Reader>) -> Self {
        Self { sender, reader }
    }

    pub async fn send(&self, data: Bytes) -> Result<(), Error> {
        self.sender.send(data).await
    }

    pub async fn recv(&mut self) -> Result<Received, Error> {
        self.reader.recv().await
    }

    pub fn disconnect(&self) {
        self.sender.disconnect();
    }

    pub async fn hang_up(mut self) {
        self.disconnect();
        self.reader.closed().await;
    }

    pub fn sender(&self) -> Sender {
        self.sender.clone()
    }

    pub fn split(self) -> (Sender, Box<dyn Reader>) {
        (self.sender, self.reader)
    }
}

const QUIET: Duration = Duration::from_secs(5);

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

pub(crate) fn pump_resized<IO>(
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
    let outbound =
        tokio::spawn(pump_outbound(reader, to_io, resize, hung_up.clone())).abort_handle();
    let held = Held::new(gathering);
    let done = tokio::spawn(pump_inbound(from_io, sender, held, hung_up.clone(), exited.clone()));
    Pumped { hung_up, exited, done, outbound }
}

async fn quiet_after(exited: &CancellationToken) {
    exited.cancelled().await;
    tokio::time::sleep(QUIET).await;
}

async fn pump_inbound(
    mut from_io: impl tokio::io::AsyncRead + Unpin,
    inbound: Sender,
    mut held: Held,
    hung_up: CancellationToken,
    exited: CancellationToken,
) {
    use tokio::io::AsyncReadExt;
    let mut chunk = vec![0u8; 16 * 1024];
    let close = loop {
        let read = tokio::select! {
            biased;
            () = hung_up.cancelled() => return,
            read = from_io.read(&mut chunk) => read,
            () = held.delay_over() => {
                if send_all(&inbound, held.rest()).await.is_err() {
                    return;
                }
                continue;
            }
            () = quiet_after(&exited) => break Close::normal(),
        };
        match read {
            Ok(0) => break Close::normal(),
            Err(e) => break Close { reason: Reason::LinkFailure, detail: e.to_string() },
            Ok(n) => held.push(&chunk[..n]),
        }
        if send_all(&inbound, std::iter::from_fn(|| held.ready())).await.is_err() {
            return;
        }
    };
    if send_all(&inbound, held.rest()).await.is_ok() {
        inbound.close(close);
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
    mut to_io: impl tokio::io::AsyncWrite + Unpin,
    resize: impl Fn(Size),
    hung_up: CancellationToken,
) {
    use tokio::io::AsyncWriteExt;
    let mut taking = true;
    loop {
        match reader.recv().await {
            Ok(Received::Data(data)) => {
                taking = taking && to_io.write_all(&data).await.is_ok();
            }
            Ok(Received::Terminal(Terminal::Size(size))) => resize(size),
            Ok(Received::Reset(_) | Received::Lost(_) | Received::Terminal(_)) => {}
            Ok(Received::Closed(_)) | Err(_) => break,
        }
    }
    let _ = to_io.shutdown().await;
    hung_up.cancel();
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
    let closed = CancellationToken::new();
    let ended: Arc<OnceLock<Close>> = Arc::default();
    let end = |tx, rx| {
        Circuit::new(
            Sender { tx, closed: closed.clone(), ended: ended.clone(), sent: Arc::default() },
            Box::new(ChannelReader { rx, closed: closed.clone(), ended: ended.clone() }),
        )
    };
    (end(a_tx, a_rx), end(b_tx, b_rx))
}

/// The reading half of an in-memory circuit; see [`pair`].
pub(crate) struct ChannelReader {
    rx: mpsc::Receiver<Sent>,
    closed: CancellationToken,
    ended: Arc<OnceLock<Close>>,
}

#[async_trait::async_trait]
impl Reader for ChannelReader {
    async fn recv(&mut self) -> Result<Received, Error> {
        let sent = tokio::select! {
            biased;
            sent = self.rx.recv() => sent,
            () = self.closed.cancelled() => self.rx.try_recv().ok(),
        };
        Ok(sent.map_or_else(
            || Received::Closed(self.ended.get().cloned().unwrap_or_else(Close::normal)),
            Received::from,
        ))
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

/// A decoder for frames separated by one delimiter byte, each decoded by
/// `decode`.  An empty or malformed frame is skipped.  Bytes after the last
/// delimiter are kept until the rest of their frame arrives.
pub struct Delimited<E> {
    delimiter: u8,
    decode: fn(&[u8]) -> Result<Vec<u8>, E>,
}

impl<E> Delimited<E> {
    pub fn new(delimiter: u8, decode: fn(&[u8]) -> Result<Vec<u8>, E>) -> Self {
        Self { delimiter, decode }
    }
}

impl<E> tokio_util::codec::Decoder for Delimited<E> {
    type Item = Vec<u8>;
    type Error = std::io::Error;

    fn decode(&mut self, src: &mut bytes::BytesMut) -> Result<Option<Vec<u8>>, std::io::Error> {
        use bytes::Buf;
        loop {
            let Some(start) = src.iter().position(|&b| b != self.delimiter) else {
                src.clear();
                return Ok(None);
            };
            src.advance(start);
            let Some(end) = src.iter().position(|&b| b == self.delimiter) else {
                return Ok(None);
            };
            let raw = src.split_to(end);
            src.advance(1);
            if let Ok(frame) = (self.decode)(&raw)
                && !frame.is_empty()
            {
                return Ok(Some(frame));
            }
        }
    }
}

/// KISS's frame end byte, its escape byte, and the byte that follows the
/// escape for each of them.
pub const FEND: u8 = 0xC0;
const FESC: u8 = 0xDB;
const TFEND: u8 = 0xDC;
const TFESC: u8 = 0xDD;

/// `bytes` with FEND and FESC escaped as KISS escapes them.
pub fn escaped(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 2);
    for &b in bytes {
        match b {
            FEND => out.extend([FESC, TFEND]),
            FESC => out.extend([FESC, TFESC]),
            b => out.push(b),
        }
    }
    out
}

/// Reverse [`escaped`].  An escape followed by any other byte yields that
/// byte, as in LinBPQ.
pub fn unescaped(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut bytes = bytes.iter();
    while let Some(&b) = bytes.next() {
        out.push(match b {
            FESC => match bytes.next() {
                Some(&TFEND) => FEND,
                Some(&TFESC) => FESC,
                Some(&other) => other,
                None => break,
            },
            b => b,
        });
    }
    out
}

/// `body` KISS-escaped and enclosed in FENDs, ready to send on a stream.
pub fn fended(body: &[u8]) -> Vec<u8> {
    let mut out = vec![FEND];
    out.extend(escaped(body));
    out.push(FEND);
    out
}

#[cfg(test)]
mod escaping_tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn fend_and_fesc_are_escaped_on_a_stream_and_read_back_as_themselves() {
        assert_eq!(escaped(&[0xC0, 0x41, 0xDB]), vec![0xDB, 0xDC, 0x41, 0xDB, 0xDD]);
        assert_eq!(unescaped(&[0xDB, 0xDC, 0x41, 0xDB, 0xDD]), vec![0xC0, 0x41, 0xDB]);
        assert_eq!(fended(b"a\xc0b"), b"\xc0a\xdb\xdcb\xc0".to_vec());
    }

    #[test]
    fn a_bad_escape_stands_for_the_byte_after_it_and_a_last_one_for_nothing() {
        assert_eq!(unescaped(&[0x01, FESC, 0x42]), vec![0x01, 0x42]);
        assert_eq!(unescaped(&[0x01, FESC]), vec![0x01]);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_payload_reads_back_from_between_its_fends(
            payload in prop::collection::vec(any::<u8>(), 0..4096),
        ) {
            let framed = fended(&payload);
            let inner = &framed[1..framed.len() - 1];
            prop_assert_eq!(framed.first(), Some(&FEND));
            prop_assert_eq!(framed.last(), Some(&FEND));
            prop_assert!(!inner.contains(&FEND));
            prop_assert_eq!(unescaped(inner), payload);
        }

        #[test]
        fn any_bytes_unescape(input in prop::collection::vec(any::<u8>(), 0..4096)) {
            prop_assert!(unescaped(&input).len() <= input.len());
        }
    }
}

#[cfg(test)]
mod channel_adapter_tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn hanging_up_an_in_memory_circuit_ends_it_for_the_far_end_after_what_was_sent() {
        let (near, mut far) = pair(4);
        near.send(Bytes::from_static(b"73")).await.unwrap();
        near.hang_up().await;
        assert_eq!(far.recv().await, Ok(Received::Data(Bytes::from_static(b"73"))));
        assert_eq!(far.recv().await, Ok(Received::Closed(Close::normal())));
    }

    mod properties {
        use super::*;
        use proptest::collection::vec;
        use proptest::prelude::*;
        use tokio_util::codec::Decoder;

        fn kiss(raw: &[u8]) -> Result<Vec<u8>, ()> {
            match raw.split_first() {
                Some((0, rest)) => Ok(rest.to_vec()),
                _ => Err(()),
            }
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn delimited_frames_come_back_whatever_the_chunks(
                frames in vec(vec(any::<u8>().prop_filter("not FEND", |b| *b != 0xC0), 0..40), 0..8),
                cuts in vec(any::<prop::sample::Index>(), 0..8),
            ) {
                let mut wire = vec![0xC0];
                for frame in &frames {
                    wire.push(0);
                    wire.extend_from_slice(frame);
                    wire.push(0xC0);
                }
                let mut at: Vec<usize> = cuts.iter().map(|c| c.index(wire.len() + 1)).collect();
                at.push(0);
                at.push(wire.len());
                at.sort_unstable();
                let mut codec = Delimited::new(0xC0, kiss);
                let mut buffer = bytes::BytesMut::new();
                let mut decoded = Vec::new();
                for pair in at.windows(2) {
                    buffer.extend_from_slice(&wire[pair[0]..pair[1]]);
                    while let Some(frame) = codec.decode(&mut buffer).unwrap() {
                        decoded.push(frame);
                    }
                }
                let expected: Vec<Vec<u8>> = frames.into_iter().filter(|f| !f.is_empty()).collect();
                prop_assert_eq!(decoded, expected);
            }

            #[test]
            fn any_bytes_are_frames_or_are_passed_over(
                chunks in vec(vec(any::<u8>(), 0..64), 0..8),
                delimiter in any::<u8>(),
            ) {
                let mut codec = Delimited::new(delimiter, kiss);
                let mut buffer = bytes::BytesMut::new();
                for chunk in chunks {
                    buffer.extend_from_slice(&chunk);
                    while let Some(frame) = codec.decode(&mut buffer).unwrap() {
                        prop_assert!(!frame.is_empty());
                        prop_assert!(!frame.contains(&delimiter));
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn what_was_sent_before_hanging_up_is_still_read() {
        let (a, mut b) = pair(4);
        a.send(Bytes::from_static(b"goodbye")).await.unwrap();
        a.disconnect();
        assert_eq!(b.recv().await, Ok(Received::Data(Bytes::from_static(b"goodbye"))));
        assert_eq!(b.recv().await, Ok(Received::Closed(Close::normal())));
    }

    #[tokio::test]
    async fn an_in_memory_peer_reads_a_terminal_change_between_the_data_around_it() {
        let (mut a, mut b) = pair(4);
        a.send(Bytes::from_static(b"one")).await.unwrap();
        a.sender().set_terminal(Terminal::Binary(true)).await.unwrap();
        a.send(Bytes::from_static(b"two")).await.unwrap();
        assert_eq!(b.recv().await, Ok(Received::Data(Bytes::from_static(b"one"))));
        assert_eq!(b.recv().await, Ok(Received::Terminal(Terminal::Binary(true))));
        assert_eq!(b.recv().await, Ok(Received::Data(Bytes::from_static(b"two"))));
        b.sender().set_terminal(Terminal::LocalEcho(true)).await.unwrap();
        assert_eq!(a.recv().await, Ok(Received::Terminal(Terminal::LocalEcho(true))));
    }

    #[tokio::test]
    async fn pair_delivers_both_directions() {
        let (mut a, mut b) = pair(4);
        a.send(Bytes::from_static(b"ping")).await.unwrap();
        assert_eq!(b.recv().await, Ok(Received::Data(Bytes::from_static(b"ping"))));
        b.send(Bytes::from_static(b"pong")).await.unwrap();
        assert_eq!(a.recv().await, Ok(Received::Data(Bytes::from_static(b"pong"))));
    }

    #[tokio::test]
    async fn disconnect_ends_conversation() {
        let (a, mut b) = pair(4);
        a.disconnect();
        assert_eq!(b.recv().await, Ok(Received::Closed(Close::normal())));
        assert_eq!(a.send(Bytes::from_static(b"x")).await, Err(Error::Disconnected));
    }

    #[tokio::test]
    async fn a_pair_closed_for_a_reason_reads_as_that_reason_after_what_was_sent() {
        let (a, mut b) = pair(4);
        a.send(Bytes::from_static(b"last")).await.unwrap();
        let failed = Close { reason: Reason::LinkFailure, detail: "connection reset".to_owned() };
        a.sender().close(failed.clone());
        a.sender().close(Close::normal());
        assert_eq!(b.recv().await, Ok(Received::Data(Bytes::from_static(b"last"))));
        assert_eq!(b.recv().await, Ok(Received::Closed(failed)));
        assert_eq!(a.send(Bytes::from_static(b"x")).await, Err(Error::Disconnected));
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
            Ok(Received::Closed(Close {
                reason: Reason::LinkFailure,
                detail: "connection reset".to_owned()
            }))
        );
    }

    #[tokio::test]
    async fn output_gathered_before_the_stream_fails_is_sent_before_the_circuit_ends() {
        use tokio::io::AsyncReadExt;
        let (ours, mut theirs) = pair(4);
        let output = tokio::io::join((&b"73"[..]).chain(Failing), tokio::io::sink());
        let gathering = Gathering {
            limit: std::num::NonZeroUsize::new(256).unwrap(),
            delay: Duration::from_millis(250),
        };
        pump_resized(ours, output, Some(gathering), |_| {});
        assert_eq!(theirs.recv().await, Ok(Received::Data(Bytes::from_static(b"73"))));
        assert_eq!(
            theirs.recv().await,
            Ok(Received::Closed(Close {
                reason: Reason::LinkFailure,
                detail: "connection reset".to_owned()
            }))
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
            match circuit.recv().await.unwrap() {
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

    #[tokio::test]
    async fn a_pumped_stream_that_ends_ends_its_circuit_as_normal() {
        let (ours, mut theirs) = pair(4);
        pump(ours, tokio::io::join(tokio::io::empty(), tokio::io::sink()));
        assert_eq!(theirs.recv().await, Ok(Received::Closed(Close::normal())));
    }

    #[tokio::test]
    async fn dropped_peer_reads_as_clean_disconnect() {
        let (a, mut b) = pair(4);
        drop(a);
        assert_eq!(b.recv().await, Ok(Received::Closed(Close::normal())));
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

    #[test]
    fn a_delimited_frame_is_given_up_whole_and_a_bad_one_is_passed_over() {
        use tokio_util::codec::Decoder;
        let upper = |raw: &[u8]| -> Result<Vec<u8>, ()> {
            if raw.contains(&b'!') { Err(()) } else { Ok(raw.to_ascii_uppercase()) }
        };
        let mut frames = Delimited::new(b'|', upper);
        let mut held = bytes::BytesMut::from(&b"||ab|bad!|cd|e"[..]);
        assert_eq!(frames.decode(&mut held).unwrap(), Some(b"AB".to_vec()));
        assert_eq!(
            frames.decode(&mut held).unwrap(),
            Some(b"CD".to_vec()),
            "the bad frame is passed over"
        );
        assert_eq!(frames.decode(&mut held).unwrap(), None, "the rest waits for its delimiter");
        assert_eq!(&held[..], b"e");
        held.extend_from_slice(b"f|");
        assert_eq!(frames.decode(&mut held).unwrap(), Some(b"EF".to_vec()));
        assert_eq!(frames.decode(&mut held).unwrap(), None);
        assert!(held.is_empty());
    }
}
