// SPDX-License-Identifier: ISC

use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};
use tokio::task::JoinHandle;

use super::bridge;
use crate::codec::TelnetStream;
use urf::circuit::{Circuit, pair};
use urf::types::circuit::{Close, Received, Terminal};

const IAC: u8 = 0xFF;
const WILL: u8 = 0xFB;
const DO: u8 = 0xFD;
const DONT: u8 = 0xFE;
const WONT: u8 = 0xFC;
const BINARY: u8 = 0x00;
const ECHO: u8 = 0x01;
const SGA: u8 = 0x03;

async fn bridged(typed: &[u8]) -> (DuplexStream, Circuit, JoinHandle<()>) {
    let (mut caller, station) = tokio::io::duplex(1024);
    let (ours, theirs) = pair(8);
    caller.write_all(typed).await.unwrap();
    let broke: &'static std::sync::OnceLock<String> = Box::leak(Box::default());
    let bridge = tokio::spawn(bridge(TelnetStream::new(station), ours, broke));
    (caller, theirs, bridge)
}

async fn heard(caller: &mut DuplexStream, length: usize) -> Vec<u8> {
    let mut bytes = vec![0; length];
    caller.read_exact(&mut bytes).await.unwrap();
    bytes
}

fn data(bytes: &'static [u8]) -> Received {
    Received::Data(Bytes::from_static(bytes))
}

#[tokio::test]
async fn characters_and_the_negotiation_behind_them_reach_the_circuit_in_order() {
    let (mut caller, mut circuit, _bridge) = bridged(&[b'a', b'b', IAC, DONT, ECHO]).await;
    assert_eq!(circuit.recv().await, Ok(data(b"ab")));
    assert_eq!(circuit.recv().await, Ok(Received::Terminal(Terminal::LocalEcho(true))));

    caller.write_all(&[IAC, DO, ECHO]).await.unwrap();
    assert_eq!(circuit.recv().await, Ok(Received::Terminal(Terminal::LocalEcho(false))));

    caller.write_all(&[IAC, WILL, SGA]).await.unwrap();
    assert_eq!(heard(&mut caller, 3).await, [IAC, DONT, SGA]);
    caller.write_all(b"c").await.unwrap();
    assert_eq!(circuit.recv().await, Ok(data(b"c")));
}

#[tokio::test]
async fn each_line_end_reaches_the_circuit_as_one_carriage_return() {
    let (mut caller, mut circuit, _bridge) = bridged(b"one\r\ntwo\r").await;
    assert_eq!(circuit.recv().await, Ok(data(b"one\rtwo\r")));
    caller.write_all(b"\nthree\r\0").await.unwrap();
    assert_eq!(circuit.recv().await, Ok(data(b"three\r")));
}

#[tokio::test]
async fn a_caller_is_read_octet_for_octet_from_its_agreeing_to_binary_to_its_ending_it() {
    let (mut caller, mut circuit, _bridge) = bridged(&[]).await;
    let sender = circuit.sender();
    sender.set_terminal(Terminal::Binary(true)).await.unwrap();
    assert_eq!(heard(&mut caller, 6).await, [IAC, WILL, BINARY, IAC, DO, BINARY]);
    caller.write_all(b"a\r\n").await.unwrap();
    assert_eq!(circuit.recv().await, Ok(data(b"a\r")));
    caller.write_all(&[IAC, WILL, BINARY, b'b', b'\r', b'\n', b'\r', 0]).await.unwrap();
    assert_eq!(circuit.recv().await, Ok(data(b"b\r\n\r\0")));

    sender.set_terminal(Terminal::Binary(false)).await.unwrap();
    assert_eq!(heard(&mut caller, 6).await, [IAC, WONT, BINARY, IAC, DONT, BINARY]);
    caller.write_all(b"c\r\n").await.unwrap();
    assert_eq!(circuit.recv().await, Ok(data(b"c\r\n")));
    caller.write_all(&[IAC, WONT, BINARY, b'd', b'\r', b'\n']).await.unwrap();
    assert_eq!(circuit.recv().await, Ok(data(b"d\r")));
}

#[tokio::test]
async fn the_circuit_reaches_the_caller_until_it_closes() {
    let (mut caller, circuit, bridge) = bridged(&[]).await;
    circuit.send(Bytes::from_static(b"hi\xff")).await.unwrap();
    assert_eq!(heard(&mut caller, 4).await, b"hi\xff\xff");

    let sender = circuit.sender();
    sender.set_terminal(Terminal::LocalEcho(true)).await.unwrap();
    sender.set_terminal(Terminal::Binary(true)).await.unwrap();
    assert_eq!(heard(&mut caller, 6).await, [IAC, WILL, BINARY, IAC, DO, BINARY]);

    drop(circuit);
    drop(sender);
    bridge.await.unwrap();
}

#[tokio::test]
async fn a_caller_hanging_up_ends_its_circuit() {
    let (caller, mut circuit, bridge) = bridged(&[]).await;
    drop(caller);
    bridge.await.unwrap();
    assert_eq!(circuit.recv().await, Ok(Received::Closed(Close::normal())));
}

#[tokio::test]
async fn a_circuit_that_takes_no_more_ends_the_bridge() {
    let (_caller, circuit, bridge) = bridged(b"x").await;
    let (_sender, reader) = circuit.split();
    drop(reader);
    bridge.await.unwrap();
}

#[tokio::test]
async fn a_circuit_that_cannot_be_told_of_the_callers_echo_ends_the_bridge() {
    let (_caller, circuit, bridge) = bridged(&[IAC, DONT, ECHO]).await;
    let (_sender, reader) = circuit.split();
    drop(reader);
    bridge.await.unwrap();
}

struct Unwritable {
    typed: Vec<u8>,
}

impl AsyncRead for Unwritable {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _context: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.typed.is_empty() {
            return Poll::Pending;
        }
        buf.put_slice(&std::mem::take(&mut self.typed));
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Unwritable {
    fn poll_write(
        self: Pin<&mut Self>,
        _context: &mut Context<'_>,
        _buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into()))
    }

    fn poll_flush(self: Pin<&mut Self>, _context: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(
        self: Pin<&mut Self>,
        _context: &mut Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

async fn unwritable_ends_its_circuit(sent: Option<Terminal>) {
    let (ours, mut theirs) = pair(8);
    match sent {
        Some(terminal) => theirs.sender().set_terminal(terminal).await.unwrap(),
        None => theirs.send(Bytes::from_static(b"lost")).await.unwrap(),
    }
    bridge(TelnetStream::new(Unwritable { typed: Vec::new() }), ours, &std::sync::OnceLock::new())
        .await;
    assert_eq!(theirs.recv().await, Ok(Received::Closed(Close::normal())));
}

#[tokio::test]
async fn data_the_caller_cannot_be_sent_ends_its_circuit() {
    unwritable_ends_its_circuit(None).await;
}

#[tokio::test]
async fn binary_the_caller_cannot_be_asked_for_ends_its_circuit() {
    unwritable_ends_its_circuit(Some(Terminal::Binary(true))).await;
}

#[tokio::test]
async fn a_negotiation_the_caller_cannot_be_answered_ends_its_circuit() {
    let (ours, mut theirs) = pair(8);
    let caller = Unwritable { typed: vec![IAC, WILL, SGA] };
    bridge(TelnetStream::new(caller), ours, &std::sync::OnceLock::new()).await;
    assert_eq!(theirs.recv().await, Ok(Received::Closed(Close::normal())));
}
