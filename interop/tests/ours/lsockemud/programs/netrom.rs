// SPDX-License-Identifier: ISC

use std::path::Path;

use bytes::Bytes;
use packet_api::v1;
use rax25_testkit::program::Linking;
use urf::ax25::wire::NeighborLinked;
use urf::netrom::wire::{Address, Caller, Ended, Established};
use urf::packet::calls::Cause;
use urf::packet::double::Recorder;
use urf::packet::link::{Link, Medium};
use urf::port;
use urf::station::testing::id;

use crate::lsockemud::programs::answers::{LISTENING, hello_answered};
use crate::lsockemud::programs::calls::{
    ENDED, STREAM_SOCKET, STREAMED, Station, answered, interrupted_while_placed,
    read_once_readable, until, until_a_thread_waits_in_read, waited,
};

const NR0: &str = r#"interface "nr0" { netrom { id "KZ2X-2"; alias "KZNODE"; }; }"#;

const CALLER: &str = "  length: 72\n\
                      \x20 G4KLX via N0CALL\n";

fn through() -> NeighborLinked {
    let link = Link {
        port: "vhf".parse::<port::Name>().unwrap(),
        medium: Medium::Wire,
        bit_rate: 1200,
        largest_frame: 330,
    };
    NeighborLinked { neighbor: id("N0CALL"), link, local: id("KZ2X") }
}

fn station() -> Station {
    let station = Station::serving(NR0, "nr0");
    station.recorder.netrom_circuits_as(Some(Established {
        remote: Address { node: id("N0CALL"), user: id("N0CALL") },
        local: Address { node: id("KZ2X"), user: id("KZ2X-2") },
        window: 4,
        largest_packet: 32_639,
        through: through(),
    }));
    station
}

fn nr0_held() -> Vec<v1::BindRequest> {
    let advertise = v1::netrom::Advertisement {
        alias: Some(v1::netrom::Alias { alias: "KZNODE".to_owned() }),
        quality: 255,
    };
    let name = v1::netrom::Name {
        station: Some(v1::ax25::Pattern { callsign: "KZ2X".to_owned(), ssid: Some(2) }),
        advertise: vec![advertise],
        families: Vec::new(),
    };
    let bind = v1::netrom::Bind { name: Some(name), backlog: None, answer_time: None };
    vec![v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Netrom(bind)) }]
}

fn seconds(seconds: i64) -> prost_types::Duration {
    prost_types::Duration { seconds, nanos: 0 }
}

fn option(value: v1::netrom::option::Value) -> v1::netrom::Option {
    v1::netrom::Option { value: Some(value) }
}

fn node_called(options: Vec<v1::netrom::Option>) -> Vec<v1::netrom::ConnectRequest> {
    let descriptor = Bytes::from_static(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1]);
    let node = v1::ax25::Address { callsign: "N0CALL".to_owned(), ssid: 0 };
    let dial = v1::netrom::Dial {
        destination: Some(v1::netrom::dial::Destination::Node(node)),
        user: Some(v1::ax25::Address { callsign: "KZ2X".to_owned(), ssid: 2 }),
        through: None,
        options,
    };
    let endpoint = Some(v1::netrom::Endpoint { descriptor });
    vec![v1::netrom::ConnectRequest { endpoint, dial: Some(dial) }]
}

fn client(linking: Linking) {
    let station = station();
    let program = station.run(linking, &[Path::new("netrom-client")]);
    answered(&station.recorder);
    let expected = "socket: descriptor EDOM\n\
                    setsockopt(SOL_NETROM, NETROM_T1, 30): 0 EDOM\n\
                    getsockopt(SOL_NETROM, NETROM_T1): 0 EDOM\n\
                    \x20 30\n\
                    setsockopt(SOL_NETROM, NETROM_T2, 3): 0 EDOM\n\
                    getsockopt(SOL_NETROM, NETROM_T2): 0 EDOM\n\
                    \x20 3\n\
                    setsockopt(SOL_NETROM, NETROM_N2, 5): 0 EDOM\n\
                    getsockopt(SOL_NETROM, NETROM_N2): 0 EDOM\n\
                    \x20 5\n\
                    setsockopt(SOL_NETROM, NETROM_T4, 60): 0 EDOM\n\
                    getsockopt(SOL_NETROM, NETROM_T4): 0 EDOM\n\
                    \x20 60\n\
                    setsockopt(SOL_NETROM, NETROM_IDLE, 10): 0 EDOM\n\
                    getsockopt(SOL_NETROM, NETROM_IDLE): 0 EDOM\n\
                    \x20 10\n\
                    setsockopt(SOL_NETROM, NETROM_PACLEN, 128): -1 ENOPROTOOPT\n\
                    getsockopt(SOL_NETROM, NETROM_PACLEN): -1 ENOPROTOOPT\n\
                    \x20 -1\n\
                    bind: 0 EDOM\n\
                    connect: 0 EDOM\n\
                    getsockname: 0 EDOM\n\
                    \x20 length: 16\n\
                    \x20 KZ2X-2\n\
                    getpeername: 0 EDOM\n\
                    \x20 length: 72\n\
                    \x20 KZ2X-2 via N0CALL\n\
                    write: 6 EDOM\n\
                    recvfrom: 8 EDOM\n\
                    \x20 length: 72\n\
                    \x20 KZ2X-2 via N0CALL\n\
                    \x20 | welcome\n\
                    close: 0 EDOM\n";
    assert_eq!(program.output(), expected);
    until(|| station.recorder.disconnects(0) == 1);
    let no_address =
        v1::netrom::Bind { name: Some(v1::netrom::Name::default()), ..Default::default() };
    let no_address =
        v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Netrom(no_address)) };
    assert_eq!(station.recorder.binds(), vec![no_address]);
    let carried = vec![
        option(v1::netrom::option::Value::T1(seconds(30))),
        option(v1::netrom::option::Value::N2(5)),
        option(v1::netrom::option::Value::Busy(seconds(60))),
        option(v1::netrom::option::Value::Idle(seconds(600))),
    ];
    assert_eq!(station.recorder.netrom_connects(), node_called(carried));
}

#[test]
fn a_netrom_stream_socket_places_a_stream_call_reads_a_line_in_parts_and_then_its_end() {
    let station = station();
    let program = station.run(Linking::Linked, &[Path::new("netrom-stream")]);
    answered(&station.recorder);
    station.recorder.close(0);
    assert_eq!(program.output(), format!("{STREAM_SOCKET}{STREAMED}"));
    let stream = vec![option(v1::netrom::option::Value::Stream(true))];
    assert_eq!(station.recorder.netrom_connects(), node_called(stream));
}

#[test]
fn a_netrom_client_sets_each_option_calls_a_node_from_nr0_and_learns_both_ends_and_the_sender() {
    client(Linking::Linked);
}

#[test]
fn a_netrom_client_preloaded_calls_a_node_from_nr0_and_exchanges_lines() {
    client(Linking::Preloaded);
}

#[test]
fn a_netrom_client_linked_statically_calls_a_node_from_nr0_and_exchanges_lines() {
    client(Linking::Static);
}

fn caller() -> Caller {
    Caller {
        remote: Address { node: id("N0CALL"), user: id("G4KLX") },
        local: id("KZ2X-2"),
        window: 4,
        through: through(),
    }
}

fn answered_plainly() -> Vec<v1::AnswerRequest> {
    let descriptor = Bytes::from_static(&[b'r', 0, 0, 0, 0, 0, 0, 0, 3]);
    let ringing = Some(v1::netrom::Ringing { descriptor });
    let answer = v1::netrom::Answer { ringing, options: Vec::new() };
    vec![v1::AnswerRequest { protocol: Some(v1::answer_request::Protocol::Netrom(answer)) }]
}

fn server(linking: Linking) {
    let station = station();
    let mut program = station.run(linking, &[Path::new("netrom-server")]);
    program.printed(LISTENING);
    station.recorder.netrom_rings(0, caller());
    until(|| station.recorder.answers().len() == 1);
    hello_answered(&station);
    let expected = format!(
        "{LISTENING}\
         poll: 1 EDOM\n\
         \x20 revents: POLLIN\n\
         accept: descriptor EDOM\n\
         {CALLER}\
         \x20 close-on-exec: 0\n\
         \x20 non-blocking: 0\n\
         getpeername: 0 EDOM\n\
         {CALLER}\
         read: 6 EDOM\n\
         \x20 | hello\n\
         write: 8 EDOM\n\
         close: 0 EDOM\n\
         close: 0 EDOM\n"
    );
    assert_eq!(program.output(), expected);
    until(|| station.recorder.disconnects(0) == 1);
    assert_eq!(station.recorder.binds(), nr0_held());
    assert_eq!(station.recorder.answers(), answered_plainly());
    assert_eq!(station.recorder.rejects(), Vec::new());
}

#[test]
fn a_netrom_server_listens_at_nr0_accepts_a_call_learns_its_user_and_node_and_answers_a_line() {
    server(Linking::Linked);
}

#[test]
fn a_netrom_server_preloaded_accepts_a_call_and_learns_its_user_and_node() {
    server(Linking::Preloaded);
}

#[test]
fn a_netrom_server_linked_statically_accepts_a_call_and_learns_its_user_and_node() {
    server(Linking::Static);
}

fn ended(linking: Linking) -> String {
    let station = station();
    let program = station.run(linking, &[Path::new("netrom-ended")]);
    until(|| station.recorder.netrom_connects().len() == 1);
    station.recorder.send_on(0, Bytes::from_static(b"last\r"));
    station.recorder.close(0);
    program.output()
}

#[test]
fn once_the_far_node_disconnects_each_receive_reads_what_came_first_and_then_enotconn() {
    assert_eq!(ended(Linking::Linked), ENDED);
}

#[test]
fn once_the_far_node_disconnects_each_receive_preloaded_is_enotconn() {
    assert_eq!(ended(Linking::Preloaded), ENDED);
}

fn ended_while_waiting(end: impl FnOnce(&Recorder)) -> String {
    let station = station();
    let program = station.run(Linking::Linked, &[Path::new("netrom-waiting")]);
    until(|| station.recorder.netrom_connects().len() == 1);
    until_a_thread_waits_in_read(&program);
    end(&station.recorder);
    program.output()
}

#[test]
fn an_orderly_netrom_disconnect_is_enotconn_to_a_read_already_waiting() {
    assert_eq!(ended_while_waiting(|recorder| recorder.close(0)), waited("ENOTCONN"));
}

#[test]
fn a_netrom_circuit_that_times_out_is_etimedout_once_to_a_read_already_waiting() {
    let timed_out = |recorder: &Recorder| recorder.netrom_ends(0, Cause::Protocol(Ended::TimedOut));
    assert_eq!(ended_while_waiting(timed_out), waited("ETIMEDOUT"));
}

#[test]
fn a_netrom_circuit_that_times_out_is_enotconn_to_a_read_begun_after_and_so_error_etimedout() {
    let station = station();
    let program = station.run(Linking::Linked, &[Path::new("netrom-readable")]);
    until(|| station.recorder.netrom_connects().len() == 1);
    station.recorder.netrom_ends(0, Cause::Protocol(Ended::TimedOut));
    assert_eq!(program.output(), read_once_readable("ETIMEDOUT"));
}

#[test]
fn a_netrom_circuit_the_far_end_resets_is_econnreset_once_to_a_read_already_waiting() {
    let reset = |recorder: &Recorder| recorder.netrom_ends(0, Cause::Protocol(Ended::Reset));
    assert_eq!(ended_while_waiting(reset), waited("ECONNRESET"));
}

#[test]
fn a_blocking_netrom_connect_a_signal_interrupts_is_ealready_or_eintr_as_its_handler_restarts_or_not()
 {
    let station = station();
    station.recorder.hold_calls();
    let placed = |recorder: &Recorder| recorder.netrom_connects().len();
    interrupted_while_placed(&station, "netrom-interrupted", placed, "EALREADY");
}
