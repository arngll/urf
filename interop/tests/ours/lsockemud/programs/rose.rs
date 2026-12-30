// SPDX-License-Identifier: ISC

use std::path::Path;

use bytes::Bytes;
use packet_api::v1;
use rax25_testkit::program::Linking;
use urf::ax25::wire::NeighborLinked;
use urf::packet::calls;
use urf::packet::double::Recorder;
use urf::packet::link::{Link, Medium};
use urf::packet::wire::Local;
use urf::port;
use urf::rose::codec::packet::Lci;
use urf::rose::wire::{Caller, Cause, Cleared, Established, Path as Digipeaters, UserData};
use urf::rose::{self, Address};
use urf::station::testing::id;

use crate::lsockemud::programs::answers::hello_answered;
use crate::lsockemud::programs::calls::{
    ENDED, STREAM_SOCKET, STREAMED, Station, answered as line_answered, interrupted_while_placed,
    read_once_readable, until, until_a_thread_waits_in_read, waited,
};

const ROSE0: &str = r#"interface "rose0" { rose { address "3100123456"; }; }"#;

const FAR: &str = "  length: 64\n\
                   \x20 3100765432 G4KLX via N0CALL\n";

const CALLER: &str = "  length: 64\n\
                      \x20 3100765432 G4KLX via N0CALL via W7CCC\n";

const NEAR: &str = "  length: 64\n\
                    \x20 3100123456 KZ2X-7\n";

fn station(digits: &str, call: &str) -> rose::wire::Station {
    rose::wire::Station { address: digits.parse::<Address>().unwrap(), ax25: id(call) }
}

fn through() -> NeighborLinked {
    let link = Link {
        port: "vhf".parse::<port::Name>().unwrap(),
        medium: Medium::Wire,
        bit_rate: 1200,
        largest_frame: 330,
    };
    NeighborLinked { neighbor: id("N0CALL"), link, local: id("KZ2X") }
}

fn circuit() -> Established {
    Established {
        remote: station("3100765432", "G4KLX").into(),
        local: station("3100123456", "KZ2X-7").into(),
        lci: 1,
        largest_packet: 32_639,
        through: through(),
    }
}

fn caller() -> Caller {
    Caller {
        remote: station("3100765432", "G4KLX").into(),
        local: station("3100123456", "KZ2X-7").into(),
        via: Digipeaters::new(vec![id("W7CCC"), id("N0CALL")]).unwrap(),
        called_via: Digipeaters::new(vec![id("W7AAA"), id("W7BBB")]).unwrap(),
        through: through(),
        lci: Lci::ZERO,
        random_number: None,
        user_data: UserData::default(),
    }
}

fn serving() -> Station {
    Station::serving(ROSE0, "rose0")
}

fn x121(dnic: &str, number: &str) -> v1::rose::Address {
    v1::rose::Address { dnic: dnic.to_owned(), number: number.to_owned() }
}

fn address(callsign: &str, ssid: u32) -> v1::ax25::Address {
    v1::ax25::Address { callsign: callsign.to_owned(), ssid }
}

fn rose0_held() -> Vec<v1::BindRequest> {
    let name = v1::rose::Name {
        address: Some(x121("3100", "123456")),
        ax25: Some(address("KZ2X", 7)),
        identifiers: Vec::new(),
        calls_only: false,
    };
    let bind = v1::rose::Bind { name: Some(name), backlog: None, answer_time: None };
    vec![v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Rose(bind)) }]
}

fn seconds(seconds: i64) -> prost_types::Duration {
    prost_types::Duration { seconds, nanos: 0 }
}

fn option(value: v1::rose::option::Value) -> v1::rose::Option {
    v1::rose::Option { value: Some(value) }
}

fn far_called(options: Vec<v1::rose::Option>) -> Vec<v1::rose::ConnectRequest> {
    let descriptor = Bytes::from_static(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1]);
    let dial = v1::rose::Dial {
        destination: Some(x121("3100", "765432")),
        called: Some(address("G4KLX", 0)),
        via: vec![address("N0CALL", 0)],
        options,
        user_data: Bytes::new(),
        calling_via: vec![],
    };
    let endpoint = Some(v1::rose::Endpoint { descriptor });
    vec![v1::rose::ConnectRequest { endpoint, dial: Some(dial) }]
}

fn client(linking: Linking) {
    let daemon = serving();
    daemon.recorder.rose_circuits_as(Some(circuit()));
    let program = daemon.run(linking, &[Path::new("rose-client")]);
    until(|| daemon.recorder.written(0) == [Bytes::from_static(b"hello\r")]);
    until(|| daemon.recorder.qualified(0) == [Bytes::from_static(b"pad\r")]);
    daemon.recorder.send_on(0, Bytes::from_static(b"welcome\r"));
    daemon.recorder.qualified_on(0, Bytes::from_static(b"set\r"));
    let expected = format!(
        "socket: descriptor EDOM\n\
         setsockopt(SOL_ROSE, ROSE_T1, 30): 0 EDOM\n\
         getsockopt(SOL_ROSE, ROSE_T1): 0 EDOM\n\
         \x20 30\n\
         setsockopt(SOL_ROSE, ROSE_T2, 60): 0 EDOM\n\
         getsockopt(SOL_ROSE, ROSE_T2): 0 EDOM\n\
         \x20 60\n\
         setsockopt(SOL_ROSE, ROSE_T3, 90): 0 EDOM\n\
         getsockopt(SOL_ROSE, ROSE_T3): 0 EDOM\n\
         \x20 90\n\
         setsockopt(SOL_ROSE, ROSE_IDLE, 10): 0 EDOM\n\
         getsockopt(SOL_ROSE, ROSE_IDLE): 0 EDOM\n\
         \x20 10\n\
         setsockopt(SOL_ROSE, ROSE_HOLDBACK, 9): 0 EDOM\n\
         getsockopt(SOL_ROSE, ROSE_HOLDBACK): 0 EDOM\n\
         \x20 9\n\
         setsockopt(SOL_ROSE, ROSE_DEFER, 1): 0 EDOM\n\
         getsockopt(SOL_ROSE, ROSE_DEFER): 0 EDOM\n\
         \x20 1\n\
         setsockopt(SOL_ROSE, ROSE_QBITINCL, 1): 0 EDOM\n\
         getsockopt(SOL_ROSE, ROSE_QBITINCL): 0 EDOM\n\
         \x20 1\n\
         setsockopt(SOL_ROSE, 8, 1): -1 ENOPROTOOPT\n\
         getsockopt(SOL_ROSE, 8): -1 ENOPROTOOPT\n\
         \x20 -1\n\
         ioctl(SIOCRSGL2CALL): 0 EDOM\n\
         \x20 KZ2X\n\
         bind: 0 EDOM\n\
         connect: 0 EDOM\n\
         getsockname: 0 EDOM\n\
         {NEAR}\
         getpeername: 0 EDOM\n\
         {FAR}\
         write: 7 EDOM\n\
         write: 5 EDOM\n\
         recvfrom: 9 EDOM\n\
         {FAR}\
         \x20 qualified: 0\n\
         \x20 | welcome\n\
         recvfrom: 5 EDOM\n\
         {FAR}\
         \x20 qualified: 1\n\
         \x20 | set\n\
         ioctl(SIOCRSGCAUSE): 0 EDOM\n\
         \x20 cause: 00 diagnostic: 00\n\
         close: 0 EDOM\n"
    );
    assert_eq!(program.output(), expected);
    until(|| daemon.recorder.disconnects(0) == 1);
    assert_eq!(
        daemon.recorder.rose_clears(0),
        vec![Some(v1::rose::Clear { cause: 0, diagnostic: 0 })]
    );
    assert_eq!(daemon.recorder.binds(), rose0_held());
    let carried = vec![
        option(v1::rose::option::Value::T1(seconds(30))),
        option(v1::rose::option::Value::T2(seconds(60))),
        option(v1::rose::option::Value::T3(seconds(90))),
        option(v1::rose::option::Value::Idle(seconds(600))),
        option(v1::rose::option::Value::HoldBack(seconds(9))),
    ];
    assert_eq!(daemon.recorder.rose_connects(), far_called(carried));
}

#[test]
fn a_rose_client_sets_each_option_calls_from_rose0_and_sends_data_and_qualified_data() {
    client(Linking::Linked);
}

#[test]
fn a_rose_client_preloaded_calls_from_rose0_and_sends_data_and_qualified_data() {
    client(Linking::Preloaded);
}

#[test]
fn a_rose_client_linked_statically_calls_from_rose0_and_sends_data_and_qualified_data() {
    client(Linking::Static);
}

#[test]
fn a_rose_stream_socket_places_a_stream_call_reads_a_line_in_parts_and_then_its_end() {
    let daemon = serving();
    daemon.recorder.rose_circuits_as(Some(circuit()));
    let program = daemon.run(Linking::Linked, &[Path::new("rose-stream")]);
    line_answered(&daemon.recorder);
    daemon.recorder.close(0);
    let expected = format!(
        "{STREAM_SOCKET}\
         setsockopt(SOL_ROSE, ROSE_QBITINCL, 1): -1 ENOPROTOOPT\n\
         getsockopt(SOL_ROSE, ROSE_QBITINCL): -1 ENOPROTOOPT\n\
         \x20 -1\n\
         {STREAMED}"
    );
    assert_eq!(program.output(), expected);
    let stream = vec![option(v1::rose::option::Value::Stream(true))];
    assert_eq!(daemon.recorder.rose_connects(), far_called(stream));
}

fn refused(linking: Linking) {
    let daemon = serving();
    let cause = Cause { cause: 0x0d, diagnostic: 0x43 };
    let failed_at = Some(station("2043651002", "W7CCC-3"));
    daemon.recorder.rose_clears_with(Cleared { cause, local: false, failed_at });
    let program = daemon.run(linking, &[Path::new("rose-refused")]);
    let expected = format!(
        "socket: descriptor EDOM\n\
         bind: 0 EDOM\n\
         ioctl(SIOCRSGCAUSE): 0 EDOM\n\
         \x20 cause: 00 diagnostic: 00\n\
         connect: -1 ECONNREFUSED\n\
         ioctl(SIOCRSGCAUSE): 0 EDOM\n\
         \x20 cause: 0d diagnostic: 43\n\
         ioctl(SIOCRSGFACILITIES): 0 EDOM\n\
         \x20 source: 3100123456 KZ2X-7\n\
         \x20 dest: 3100765432 G4KLX via N0CALL\n\
         \x20 rand: 00000000\n\
         \x20 fail: 2043651002 W7CCC-3\n\
         getsockname: 0 EDOM\n\
         {NEAR}\
         close: 0 EDOM\n"
    );
    assert_eq!(program.output(), expected);
    assert_eq!(daemon.recorder.rose_connects(), far_called(Vec::new()));
}

#[test]
fn a_refused_rose_call_leaves_its_cause_diagnostic_and_the_node_it_failed_at() {
    refused(Linking::Linked);
}

#[test]
fn a_refused_rose_call_preloaded_leaves_its_cause_and_the_node_it_failed_at() {
    refused(Linking::Preloaded);
}

#[test]
fn a_refused_rose_call_linked_statically_leaves_its_cause_and_the_node_it_failed_at() {
    refused(Linking::Static);
}

fn digipeated(linking: Linking) {
    let daemon = serving();
    daemon.recorder.rose_circuits_as(Some(circuit()));
    let program = daemon.run(linking, &[Path::new("rose-digipeated")]);
    let expected = format!(
        "socket: descriptor EDOM\n\
         bind: 0 EDOM\n\
         connect: 0 EDOM\n\
         getsockname: 0 EDOM\n\
         \x20 length: 64\n\
         \x20 3100123456 KZ2X-7 via W7AAA via W7BBB\n\
         getpeername: 0 EDOM\n\
         {FAR}\
         close: 0 EDOM\n"
    );
    assert_eq!(program.output(), expected);
    let mut called = far_called(Vec::new());
    called[0].dial.as_mut().unwrap().calling_via = vec![address("W7AAA", 0), address("W7BBB", 0)];
    assert_eq!(daemon.recorder.rose_connects(), called);
}

#[test]
fn a_rose_client_bound_with_digipeaters_calls_by_them_and_by_those_it_connects_through() {
    digipeated(Linking::Linked);
}

#[test]
fn a_rose_client_bound_with_digipeaters_preloaded_calls_by_them_too() {
    digipeated(Linking::Preloaded);
}

#[test]
fn a_rose_client_bound_with_digipeaters_linked_statically_calls_by_them_too() {
    digipeated(Linking::Static);
}

fn listening(defer: u32) -> String {
    format!(
        "socket: descriptor EDOM\n\
         bind: 0 EDOM\n\
         setsockopt(SOL_ROSE, ROSE_DEFER, {defer}): 0 EDOM\n\
         getsockopt(SOL_ROSE, ROSE_DEFER): 0 EDOM\n\
         \x20 {defer}\n\
         listen: 0 EDOM\n"
    )
}

fn accepted() -> String {
    format!(
        "poll: 1 EDOM\n\
         \x20 revents: POLLIN\n\
         accept: descriptor EDOM\n\
         {CALLER}\
         getsockname: 0 EDOM\n\
         \x20 length: 64\n\
         \x20 3100123456 KZ2X-7 via W7AAA via W7BBB\n\
         getpeername: 0 EDOM\n\
         {CALLER}"
    )
}

fn answered() -> Vec<v1::AnswerRequest> {
    let descriptor = Bytes::from_static(&[b'r', 0, 0, 0, 0, 0, 0, 0, 3]);
    let ringing = Some(v1::rose::Ringing { descriptor });
    let answer = v1::rose::Answer { ringing, options: Vec::new() };
    vec![v1::AnswerRequest { protocol: Some(v1::answer_request::Protocol::Rose(answer)) }]
}

fn conversed() -> &'static str {
    "read: 6 EDOM\n\
     \x20 | hello\n\
     write: 8 EDOM\n\
     close: 0 EDOM\n\
     close: 0 EDOM\n"
}

fn server(linking: Linking) {
    let daemon = serving();
    daemon.recorder.rose_circuits_as(Some(circuit()));
    let mut program = daemon.run(linking, &[Path::new("rose-server")]);
    program.printed(&listening(0));
    daemon.recorder.rose_rings(0, caller());
    until(|| daemon.recorder.answers().len() == 1);
    hello_answered(&daemon);
    let expected = format!("{}{}{}", listening(0), accepted(), conversed());
    assert_eq!(program.output(), expected);
    until(|| daemon.recorder.disconnects(0) == 1);
    assert_eq!(daemon.recorder.binds(), rose0_held());
    assert_eq!(daemon.recorder.answers(), answered());
    assert_eq!(daemon.recorder.rejects(), Vec::new());
}

#[test]
fn a_rose_server_listens_at_rose0_accepts_a_call_learns_both_ends_and_answers_a_line() {
    server(Linking::Linked);
}

#[test]
fn a_rose_server_preloaded_accepts_a_call_and_learns_both_ends() {
    server(Linking::Preloaded);
}

#[test]
fn a_rose_server_linked_statically_accepts_a_call_and_learns_both_ends() {
    server(Linking::Static);
}

fn deferred(linking: Linking) {
    let daemon = serving();
    daemon.recorder.rose_circuits_as(Some(circuit()));
    let mut program = daemon.run(linking, &[Path::new("rose-deferred")]);
    program.printed(&listening(1));
    daemon.recorder.rose_rings(0, caller());
    until(|| daemon.recorder.answers().len() == 1);
    hello_answered(&daemon);
    let expected =
        format!("{}{}ioctl(SIOCRSACCEPT): 0 EDOM\n{}", listening(1), accepted(), conversed());
    assert_eq!(program.output(), expected);
    until(|| daemon.recorder.disconnects(0) == 1);
    assert_eq!(daemon.recorder.answers(), answered());
    assert_eq!(daemon.recorder.rejects(), Vec::new());
}

#[test]
fn a_rose_server_with_rose_defer_accepts_a_call_ringing_and_answers_it_with_siocrsaccept() {
    deferred(Linking::Linked);
}

#[test]
fn a_rose_server_with_rose_defer_preloaded_answers_a_call_with_siocrsaccept() {
    deferred(Linking::Preloaded);
}

#[test]
fn a_rose_server_with_rose_defer_linked_statically_answers_a_call_with_siocrsaccept() {
    deferred(Linking::Static);
}

fn ended(linking: Linking) -> String {
    let daemon = serving();
    daemon.recorder.rose_circuits_as(Some(circuit()));
    let program = daemon.run(linking, &[Path::new("rose-ended")]);
    until(|| daemon.recorder.rose_connects().len() == 1);
    daemon.recorder.send_on(0, Bytes::from_static(b"last\r"));
    let cause = Cause { cause: 0x01, diagnostic: 0x30 };
    let cleared = Cleared { cause, local: false, failed_at: None };
    daemon.recorder.rose_ends(0, calls::Cause::Protocol(cleared));
    program.output()
}

#[test]
fn once_the_far_end_clears_each_receive_reads_what_came_first_and_then_enotconn_at_once() {
    assert_eq!(ended(Linking::Linked), ENDED);
}

#[test]
fn once_the_far_end_clears_each_receive_preloaded_is_enotconn_at_once() {
    assert_eq!(ended(Linking::Preloaded), ENDED);
}

fn ended_while_waiting(end: impl FnOnce(&Recorder)) -> String {
    let daemon = serving();
    daemon.recorder.rose_circuits_as(Some(circuit()));
    let program = daemon.run(Linking::Linked, &[Path::new("rose-waiting")]);
    until(|| daemon.recorder.rose_connects().len() == 1);
    until_a_thread_waits_in_read(&program);
    end(&daemon.recorder);
    program.output()
}

#[test]
fn a_clear_from_the_far_end_is_enotconn_to_a_read_already_waiting() {
    assert_eq!(ended_while_waiting(|recorder| recorder.close(0)), waited("ENOTCONN"));
}

#[test]
fn a_rose_circuit_that_goes_unanswered_is_etimedout_once_to_a_read_already_waiting() {
    let unanswered =
        |recorder: &Recorder| recorder.rose_ends(0, calls::Cause::Local(Local::Unanswered));
    assert_eq!(ended_while_waiting(unanswered), waited("ETIMEDOUT"));
}

#[test]
fn a_rose_circuit_that_goes_unanswered_is_enotconn_to_a_read_begun_after_and_so_error_etimedout() {
    let daemon = serving();
    daemon.recorder.rose_circuits_as(Some(circuit()));
    let program = daemon.run(Linking::Linked, &[Path::new("rose-readable")]);
    until(|| daemon.recorder.rose_connects().len() == 1);
    daemon.recorder.rose_ends(0, calls::Cause::Local(Local::Unanswered));
    assert_eq!(program.output(), read_once_readable("ETIMEDOUT"));
}

#[test]
fn a_blocking_rose_connect_a_signal_interrupts_is_ealready_or_eintr_as_its_handler_restarts_or_not()
{
    let daemon = serving();
    daemon.recorder.rose_circuits_as(Some(circuit()));
    daemon.recorder.hold_calls();
    let placed = |recorder: &Recorder| recorder.rose_connects().len();
    interrupted_while_placed(&daemon, "rose-interrupted", placed, "EALREADY");
}
