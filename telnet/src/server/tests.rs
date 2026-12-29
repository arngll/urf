// SPDX-License-Identifier: ISC

use std::future::pending;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use rustix::net::SendFlags;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::{arrives, bridge};
use crate::codec::{self, TelnetStream};
use crate::urgent::Typed;
use testkit::messagesd::{TestStation, spawn_station};
use testkit::stationd::Station;
use urf::circuit::{Circuit, Close, Reason, Received, Terminal, pair};
use urf::hangup::Watch;
use urf::station;
use urf::station::testing::{id, who};
use urf::telemetry::testing::{keep_warnings, warnings_about};
use userd_client::auth::AuthService;

const IAC: u8 = 0xFF;
const WILL: u8 = 0xFB;
const DO: u8 = 0xFD;
const DONT: u8 = 0xFE;
const WONT: u8 = 0xFC;
const BINARY: u8 = 0x00;
const ECHO: u8 = 0x01;
const SGA: u8 = 0x03;
const INTERRUPT_PROCESS: u8 = 0xF4;

async fn bridged(typed: &[u8]) -> (DuplexStream, Circuit, JoinHandle<()>) {
    bridged_with_room(1024, typed).await
}

async fn bridged_with_room(room: usize, typed: &[u8]) -> (DuplexStream, Circuit, JoinHandle<()>) {
    let (mut caller, station) = tokio::io::duplex(room);
    let (ours, theirs) = pair(8);
    caller.write_all(typed).await.unwrap();
    let bridge = tokio::spawn(bridge(TelnetStream::new(station, None), ours, pending()));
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
    assert_eq!(circuit.recv().await, data(b"ab"));
    assert_eq!(circuit.recv().await, Received::Terminal(Terminal::LocalEcho(true)));

    caller.write_all(&[IAC, DO, ECHO]).await.unwrap();
    assert_eq!(circuit.recv().await, Received::Terminal(Terminal::LocalEcho(false)));

    caller.write_all(&[IAC, WILL, SGA]).await.unwrap();
    assert_eq!(heard(&mut caller, 3).await, [IAC, DONT, SGA]);
    caller.write_all(b"c").await.unwrap();
    assert_eq!(circuit.recv().await, data(b"c"));
}

#[tokio::test]
async fn an_interrupt_sent_as_a_command_reaches_the_circuit_with_what_was_typed_around_it() {
    let (_caller, mut circuit, _bridge) =
        bridged(&[b'l', b's', IAC, INTERRUPT_PROCESS, b'w', b'\r']).await;
    assert_eq!(circuit.recv().await, data(b"ls\x03w\r"));
}

const DATA_MARK: u8 = 0xF2;
const TERMINAL_TYPE: u8 = 24;
const TYPED_AHEAD: [u8; 11] =
    [b'l', b's', b'\r', IAC, INTERRUPT_PROCESS, b'x', IAC, DO, TERMINAL_TYPE, IAC, DATA_MARK];

async fn bridged_over_tcp(flags: SendFlags) -> (TcpStream, Circuit, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut caller = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
    let (station, _) = listener.accept().await.unwrap();
    rustix::net::sockopt::set_socket_oobinline(&station, true).unwrap();
    assert_eq!(rustix::net::send(&caller, &TYPED_AHEAD, flags), Ok(TYPED_AHEAD.len()));
    caller.write_all(b"w\r").await.unwrap();
    let typed = Typed::on(&station).unwrap();
    let (ours, theirs) = pair(8);
    let bridge = tokio::spawn(bridge(TelnetStream::new(station, Some(typed)), ours, pending()));
    (caller, theirs, bridge)
}

async fn next_two(circuit: &mut Circuit) -> [Received; 2] {
    let both = async { [circuit.recv().await, circuit.recv().await] };
    tokio::time::timeout(Duration::from_secs(5), both).await.expect("two within five seconds")
}

#[tokio::test]
async fn a_synch_discards_what_was_typed_before_it_and_obeys_the_commands_among_it() {
    let (mut caller, mut circuit, _bridge) = bridged_over_tcp(SendFlags::OOB).await;
    assert_eq!(next_two(&mut circuit).await, [data(b"\x03"), data(b"w\r")]);
    let mut answer = [0; 3];
    caller.read_exact(&mut answer).await.unwrap();
    assert_eq!(answer, [IAC, WONT, TERMINAL_TYPE]);
}

#[tokio::test]
async fn a_data_mark_that_is_not_sent_as_urgent_data_discards_nothing() {
    let (mut caller, mut circuit, _bridge) = bridged_over_tcp(SendFlags::empty()).await;
    assert_eq!(next_two(&mut circuit).await, [data(b"ls\r\x03x"), data(b"w\r")]);
    let mut answer = [0; 3];
    caller.read_exact(&mut answer).await.unwrap();
    assert_eq!(answer, [IAC, WONT, TERMINAL_TYPE]);
}

#[tokio::test]
async fn each_line_end_reaches_the_circuit_as_one_carriage_return() {
    let (mut caller, mut circuit, _bridge) = bridged(b"one\r\ntwo\r").await;
    assert_eq!(circuit.recv().await, data(b"one\rtwo\r"));
    caller.write_all(b"\nthree\r\0").await.unwrap();
    assert_eq!(circuit.recv().await, data(b"three\r"));
}

#[tokio::test]
async fn a_caller_is_read_octet_for_octet_from_its_agreeing_to_binary_to_its_ending_it() {
    let (mut caller, mut circuit, _bridge) = bridged(&[]).await;
    let sender = circuit.sender();
    sender.set_terminal(Terminal::Binary(true)).await.unwrap();
    assert_eq!(heard(&mut caller, 6).await, [IAC, WILL, BINARY, IAC, DO, BINARY]);
    caller.write_all(b"a\r\n").await.unwrap();
    assert_eq!(circuit.recv().await, data(b"a\r"));
    caller.write_all(&[IAC, WILL, BINARY, b'b', b'\r', b'\n', b'\r', 0]).await.unwrap();
    assert_eq!(circuit.recv().await, data(b"b\r\n\r\0"));

    sender.set_terminal(Terminal::Binary(false)).await.unwrap();
    assert_eq!(heard(&mut caller, 6).await, [IAC, WONT, BINARY, IAC, DONT, BINARY]);
    caller.write_all(b"c\r\n").await.unwrap();
    assert_eq!(circuit.recv().await, data(b"c\r\n"));
    caller.write_all(&[IAC, WONT, BINARY, b'd', b'\r', b'\n']).await.unwrap();
    assert_eq!(circuit.recv().await, data(b"d\r"));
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

#[tokio::test(start_paused = true)]
async fn a_flush_waits_until_the_caller_has_been_written_what_was_sent_before_it() {
    let (mut caller, theirs, _bridge) = bridged_with_room(4, &[]).await;
    theirs.send(Bytes::from_static(b"hello")).await.unwrap();
    let (written, mut flushed) = oneshot::channel();
    theirs.sender().flush(written).await.unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(60), &mut flushed).await.is_err());
    assert_eq!(heard(&mut caller, 5).await, b"hello");
    assert_eq!(flushed.await, Ok(()));
}

#[tokio::test(start_paused = true)]
async fn a_flush_fails_when_the_callers_connection_breaks_before_what_was_sent_is_written() {
    let (caller, theirs, _bridge) = bridged_with_room(4, &[]).await;
    theirs.send(Bytes::from_static(b"hello")).await.unwrap();
    let (written, mut flushed) = oneshot::channel();
    theirs.sender().flush(written).await.unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(60), &mut flushed).await.is_err());
    drop(caller);
    assert!(flushed.await.is_err());
}

#[tokio::test(start_paused = true)]
async fn output_reaches_a_caller_who_has_typed_more_than_the_circuit_holds() {
    let typed = [b'a', IAC, DONT, ECHO, b'b', IAC, DO, ECHO].repeat(5);
    let (mut caller, mut circuit, _bridge) = bridged(&typed).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    circuit.send(Bytes::from_static(b"hi")).await.unwrap();
    let hears = tokio::time::timeout(Duration::from_secs(60), heard(&mut caller, 2));
    assert_eq!(hears.await.expect("the output"), b"hi");
    for _ in 0..5 {
        assert_eq!(circuit.recv().await, data(b"a"));
        assert_eq!(circuit.recv().await, Received::Terminal(Terminal::LocalEcho(true)));
        assert_eq!(circuit.recv().await, data(b"b"));
        assert_eq!(circuit.recv().await, Received::Terminal(Terminal::LocalEcho(false)));
    }
}

#[tokio::test]
async fn a_caller_hanging_up_ends_its_circuit() {
    let (caller, mut circuit, bridge) = bridged(&[]).await;
    drop(caller);
    bridge.await.unwrap();
    assert_eq!(circuit.recv().await, Received::Closed(Close::normal()));
}

struct TypedAhead {
    caller: TcpStream,
    circuit: Circuit,
    bridge: JoinHandle<()>,
}

async fn typed_ahead_of_a_program_that_reads_nothing() -> TypedAhead {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut caller = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
    let (station, _) = listener.accept().await.unwrap();
    let watch = Watch::of(&station).unwrap();
    let (ours, circuit) = pair(1);
    caller.write_all(&[b'a', IAC, DONT, ECHO, b'b', IAC, DO, ECHO]).await.unwrap();
    let hung_up = async move { watch.hung_up().await };
    let bridge = tokio::spawn(bridge(TelnetStream::new(station, None), ours, hung_up));
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert!(!bridge.is_finished());
    TypedAhead { caller, circuit, bridge }
}

#[tokio::test(start_paused = true)]
async fn a_caller_hanging_up_behind_unread_typing_ends_its_circuit_after_a_minute() {
    let TypedAhead { caller, mut circuit, bridge } =
        typed_ahead_of_a_program_that_reads_nothing().await;
    let hung_up = Instant::now();
    drop(caller);
    let ended = tokio::time::timeout(Duration::from_secs(600), bridge).await;
    ended.expect("the caller is given up").unwrap();
    assert_eq!(hung_up.elapsed().as_secs(), 60);
    assert_eq!(circuit.recv().await, data(b"a"));
    assert_eq!(circuit.recv().await, Received::Closed(Close::normal()));
}

#[tokio::test(start_paused = true)]
async fn typing_before_a_hangup_reaches_a_program_that_reads_within_the_minute() {
    let TypedAhead { caller, mut circuit, bridge } =
        typed_ahead_of_a_program_that_reads_nothing().await;
    drop(caller);
    tokio::time::sleep(Duration::from_secs(50)).await;
    assert_eq!(circuit.recv().await, data(b"a"));
    assert_eq!(circuit.recv().await, Received::Terminal(Terminal::LocalEcho(true)));
    assert_eq!(circuit.recv().await, data(b"b"));
    assert_eq!(circuit.recv().await, Received::Terminal(Terminal::LocalEcho(false)));
    assert_eq!(circuit.recv().await, Received::Closed(Close::normal()));
    bridge.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn typing_before_a_hangup_reaches_a_program_whose_output_can_no_longer_be_written() {
    let typed = [b'a', IAC, DONT, ECHO, b'b', IAC, DO, ECHO].repeat(5);
    let (caller, mut circuit, _bridge) = bridged(&typed).await;
    drop(caller);
    circuit.send(Bytes::from_static(b"hi")).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    for _ in 0..5 {
        assert_eq!(circuit.recv().await, data(b"a"));
        assert_eq!(circuit.recv().await, Received::Terminal(Terminal::LocalEcho(true)));
        assert_eq!(circuit.recv().await, data(b"b"));
        assert_eq!(circuit.recv().await, Received::Terminal(Terminal::LocalEcho(false)));
    }
    let broken = Close { reason: Reason::LinkFailure, detail: "broken pipe".to_owned() };
    assert_eq!(circuit.recv().await, Received::Closed(broken));
}

#[tokio::test(start_paused = true)]
async fn typing_reaches_a_program_whose_output_the_caller_does_not_take() {
    let (mut caller, mut circuit, _bridge) = bridged_with_room(1, &[]).await;
    circuit.send(Bytes::from_static(b"73")).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    caller.write_all(b"x").await.unwrap();
    let typed = tokio::time::timeout(Duration::from_secs(60), circuit.recv()).await;
    assert_eq!(typed.expect("what was typed"), data(b"x"));
}

#[tokio::test(start_paused = true)]
async fn output_queued_when_the_circuit_closes_reaches_a_caller_who_goes_on_typing() {
    let (mut caller, station) = tokio::io::duplex(4);
    let (ours, theirs) = pair(64);
    for _ in 0..64 {
        theirs.send(Bytes::from_static(b"line ")).await.unwrap();
    }
    drop(theirs);
    let bridged = bridge(TelnetStream::new(station, None), ours, pending());
    let caller = async {
        caller.write_all(b"BYE\r").await.unwrap();
        let mut heard = String::new();
        caller.read_to_string(&mut heard).await.unwrap();
        heard
    };
    let ((), heard) = tokio::join!(bridged, caller);
    assert_eq!(heard, "line ".repeat(64));
}

#[tokio::test]
async fn what_a_circuit_had_queued_when_it_closed_reaches_a_caller_who_types_after() {
    for typed in [&b"x"[..], &[IAC, DONT, ECHO]] {
        let (mut caller, circuit, bridge) = bridged(typed).await;
        circuit.send(Bytes::from_static(b"hi")).await.unwrap();
        drop(circuit);
        caller.write_all(b"y").await.unwrap();
        assert_eq!(heard(&mut caller, 2).await, b"hi");
        bridge.await.unwrap();
    }
}

async fn is_given_up_a_minute_after_its_circuit_closes(circuit: Circuit, bridge: JoinHandle<()>) {
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert!(!bridge.is_finished());
    let closed = Instant::now();
    drop(circuit);
    let ended = tokio::time::timeout(Duration::from_secs(600), bridge).await;
    ended.expect("the caller is given up").unwrap();
    assert_eq!(closed.elapsed().as_secs(), 60);
}

#[tokio::test(start_paused = true)]
async fn a_caller_who_takes_no_output_is_given_up_a_minute_after_the_circuit_closes() {
    let (_caller, circuit, bridge) = bridged_with_room(1, &[]).await;
    circuit.send(Bytes::from_static(b"73")).await.unwrap();
    is_given_up_a_minute_after_its_circuit_closes(circuit, bridge).await;
}

#[tokio::test(start_paused = true)]
async fn a_caller_who_takes_no_answer_is_given_up_a_minute_after_the_circuit_closes() {
    let (mut caller, circuit, bridge) = bridged_with_room(1, &[]).await;
    caller.write_all(&[IAC, WILL, SGA]).await.unwrap();
    is_given_up_a_minute_after_its_circuit_closes(circuit, bridge).await;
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

async fn ends_as_a_broken_link_after_a_minute(caller: Unwritable, ours: Circuit, theirs: Circuit) {
    let mut theirs = theirs;
    let began = Instant::now();
    bridge(TelnetStream::new(caller, None), ours, pending()).await;
    assert_eq!(began.elapsed().as_secs(), 60);
    let broken = Close { reason: Reason::LinkFailure, detail: "broken pipe".to_owned() };
    assert_eq!(theirs.recv().await, Received::Closed(broken));
}

async fn unwritable_ends_its_circuit(sent: Option<Terminal>) {
    let (ours, theirs) = pair(8);
    match sent {
        Some(terminal) => theirs.sender().set_terminal(terminal).await.unwrap(),
        None => theirs.send(Bytes::from_static(b"lost")).await.unwrap(),
    }
    ends_as_a_broken_link_after_a_minute(Unwritable { typed: Vec::new() }, ours, theirs).await;
}

#[tokio::test(start_paused = true)]
async fn data_the_caller_cannot_be_sent_ends_its_circuit() {
    unwritable_ends_its_circuit(None).await;
}

#[tokio::test(start_paused = true)]
async fn binary_the_caller_cannot_be_asked_for_ends_its_circuit() {
    unwritable_ends_its_circuit(Some(Terminal::Binary(true))).await;
}

#[tokio::test]
async fn a_negotiation_the_caller_cannot_be_answered_ends_its_circuit() {
    let (ours, mut theirs) = pair(8);
    let caller = Unwritable { typed: vec![b'a', IAC, WILL, SGA, b'b'] };
    bridge(TelnetStream::new(caller, None), ours, pending()).await;
    assert_eq!(theirs.recv().await, data(b"a"));
    assert_eq!(theirs.recv().await, data(b"b"));
    let broken = Close { reason: Reason::LinkFailure, detail: "broken pipe".to_owned() };
    assert_eq!(theirs.recv().await, Received::Closed(broken));
}

const UNCHECKED: &str = "The station cannot check who you are right now. Call again later.\r\n";

struct Login {
    caller: DuplexStream,
    arriving: JoinHandle<Result<Option<(station::Id, bool)>, codec::Error>>,
}

impl Login {
    async fn begun(auth: &AuthService, srp: bool) -> Self {
        let (mut caller, station) = tokio::io::duplex(1024);
        let auth = auth.clone();
        let arriving = tokio::spawn(async move {
            let mut telnet = TelnetStream::new(station, None);
            arrives(&mut telnet, &auth, srp).await
        });
        let greeting = heard(&mut caller, 12).await;
        assert_eq!(greeting, *b"\xFF\xFB\x01\xFF\xFB\x03user: ");
        Self { caller, arriving }
    }

    async fn is_told(&mut self, typed: &str) {
        self.caller.write_all(typed.as_bytes()).await.unwrap();
    }

    async fn says(&mut self, until: &str) -> String {
        let mut said = Vec::new();
        while !said.ends_with(until.as_bytes()) {
            said.push(self.caller.read_u8().await.unwrap());
        }
        String::from_utf8(said).unwrap()
    }

    async fn rest(&mut self) -> String {
        let mut said = String::new();
        self.caller.read_to_string(&mut said).await.unwrap();
        said
    }

    async fn arrived(self) -> Option<(station::Id, bool)> {
        self.arriving.await.unwrap().unwrap()
    }
}

#[tokio::test]
async fn userd_is_asked_once_about_a_caller_before_the_password_is_asked_for() {
    let (station, mut asked) = Station::running().withholding(&[]);
    let auth = &station.users.auth;
    auth.set_password(&who("KZ2X"), "hunter2").await.unwrap();
    let mut proved = Login::begun(auth, false).await;
    proved.is_told("kz2x\rhunter2\r").await;
    assert_eq!(proved.arrived().await, Some((id("KZ2X"), true)));
    let mut unproved = Login::begun(auth, false).await;
    unproved.is_told("w1aw\r").await;
    assert_eq!(unproved.arrived().await, Some((id("W1AW"), false)));
    let asked: Vec<_> = std::iter::from_fn(|| asked.try_recv().ok()).collect();
    assert_eq!(asked, ["SetPassword", "Describe", "LogIn", "Describe"]);
}

#[tokio::test(start_paused = true)]
async fn a_caller_is_told_to_call_again_when_userd_does_not_describe_them_within_five_seconds() {
    keep_warnings();
    let (station, _asked) = Station::running().withholding(&["Describe"]);
    let mut login = Login::begun(&station.users.auth, false).await;
    let typed = Instant::now();
    login.is_told("g4klx\r").await;
    assert_eq!(login.rest().await, format!("g4klx\r\n{UNCHECKED}"));
    assert_eq!(typed.elapsed(), Duration::from_secs(5));
    assert_eq!(login.arrived().await, None);
    assert_eq!(
        warnings_about("G4KLX"),
        ["G4KLX cannot be checked: userd did not answer within 5s"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_caller_is_told_to_call_again_when_userd_gives_no_challenge_within_five_seconds() {
    let (station, _asked) = Station::running().withholding(&["Challenge"]);
    let mut login = Login::begun(&station.users.auth, true).await;
    let typed = Instant::now();
    login.is_told("kz2x\r").await;
    assert_eq!(login.rest().await, format!("kz2x\r\n{UNCHECKED}"));
    assert_eq!(typed.elapsed(), Duration::from_secs(5));
    assert_eq!(login.arrived().await, None);
}

#[tokio::test]
async fn a_caller_is_told_to_call_again_when_userd_does_not_check_the_password_in_five_seconds() {
    let (station, _asked) = Station::running().withholding(&["LogIn"]);
    station.users.auth.set_password(&who("KZ2X"), "hunter2").await.unwrap();
    let mut login = Login::begun(&station.users.auth, false).await;
    login.is_told("kz2x\r").await;
    assert_eq!(login.says("password: ").await, "kz2x\r\npassword: ");
    tokio::time::pause();
    let typed = Instant::now();
    login.is_told("hunter2\r").await;
    assert_eq!(login.rest().await, format!("\r\n{UNCHECKED}"));
    assert_eq!(typed.elapsed().as_secs(), 5);
    assert_eq!(login.arrived().await, None);
}

#[tokio::test]
async fn a_caller_is_told_to_call_again_when_userd_does_not_check_the_proof_in_five_seconds() {
    let (station, _asked) = Station::running().withholding(&["Prove"]);
    station.users.auth.set_password(&who("KZ2X"), "hunter2").await.unwrap();
    let mut login = Login::begun(&station.users.auth, true).await;
    login.is_told("kz2x\r").await;
    assert_eq!(login.says("SRP ").await, "kz2x\r\nSRP ");
    login.says("\r\n").await;
    tokio::time::pause();
    let typed = Instant::now();
    login.is_told("00 00\r").await;
    assert_eq!(login.rest().await, format!("\r\n{UNCHECKED}"));
    assert_eq!(typed.elapsed().as_secs(), 5);
    assert_eq!(login.arrived().await, None);
}

async fn begun_for_kz2x(srp: bool) -> (Login, TestStation) {
    let (station, _cancel) = spawn_station();
    station.users.auth.set_password(&who("KZ2X"), "hunter2").await.unwrap();
    (Login::begun(&station.users.auth, srp).await, station)
}

const REFUSED: &str = "kz2x\r\npassword: \r\nInvalid password\r\n";

#[tokio::test(start_paused = true)]
async fn the_fourth_wrong_password_is_answered_after_five_seconds() {
    let (mut login, _station) = begun_for_kz2x(false).await;
    let start = Instant::now();
    for _ in 0..3 {
        login.is_told("kz2x\rwrong\r").await;
        assert_eq!(login.says("user: ").await, format!("{REFUSED}user: "));
    }
    assert_eq!(start.elapsed(), Duration::ZERO);
    login.is_told("kz2x\rwrong\r").await;
    assert_eq!(login.says("user: ").await, format!("{REFUSED}user: "));
    assert_eq!(start.elapsed(), Duration::from_secs(5));
    login.is_told("kz2x\rhunter2\r").await;
    assert_eq!(login.arrived().await, Some((id("KZ2X"), true)));
}

#[tokio::test(start_paused = true)]
async fn the_tenth_wrong_password_is_answered_and_the_caller_hung_up_on() {
    let (mut login, _station) = begun_for_kz2x(false).await;
    let start = Instant::now();
    for _ in 0..9 {
        login.is_told("kz2x\rwrong\r").await;
        assert_eq!(login.says("user: ").await, format!("{REFUSED}user: "));
    }
    login.is_told("kz2x\rwrong\r").await;
    assert_eq!(login.rest().await, REFUSED);
    assert_eq!(start.elapsed(), Duration::from_secs(105));
    assert_eq!(login.arrived().await, None);
}

#[tokio::test(start_paused = true)]
async fn a_login_under_a_name_that_is_no_callsign_counts_as_a_failed_one() {
    let (mut login, _station) = begun_for_kz2x(false).await;
    let start = Instant::now();
    for waited in [0, 0, 0, 5] {
        login.is_told("first.last\r").await;
        assert_eq!(
            login.says("user: ").await,
            "first.last\r\nThat is not a callsign. Type the callsign alone, such as W1AW.\r\nuser: "
        );
        assert_eq!(start.elapsed(), Duration::from_secs(waited));
    }
}

#[tokio::test(start_paused = true)]
async fn a_wrong_proof_counts_as_a_wrong_password_does() {
    let (mut login, _station) = begun_for_kz2x(true).await;
    let start = Instant::now();
    for waited in [0, 5] {
        login.is_told("kz2x\r00 00\rwrong\r").await;
        login.says("SRP FAIL\r\n").await;
        assert_eq!(start.elapsed(), Duration::ZERO);
        assert_eq!(login.says("user: ").await, "password: \r\nInvalid password\r\nuser: ");
        assert_eq!(start.elapsed(), Duration::from_secs(waited));
    }
}
