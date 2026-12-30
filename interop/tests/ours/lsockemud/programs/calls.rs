// SPDX-License-Identifier: ISC

use std::path::Path;
use std::process::Command;

use bytes::Bytes;
use packet_api::v1;
use rax25_testkit::program::{FORTIFIED, Linking, Program, Running};
use rax25_testkit::script;
use rax25_wire::{Family, Kind, Reply, Request};
use tokio::runtime::Runtime;
use urf::ax25::wire::{Effective, Ended, Established, Path as Digipeaters, Version};
use urf::netrom::wire::Node;
use urf::packet::calls::{Cause, Figures};
use urf::packet::double::{Double, Recorder};
use urf::packet::link::{Link, Medium};
use urf::port;
use urf::rose;
use urf::rose::Address;
use urf::station::testing::id;
use urf::station::wire::Identity;

use crate::lsockemud::programs::SOURCES;
use crate::lsockemud::programs::lsockemud::{Daemon, PATIENCE, Packetd};

pub const INTERFACES: &str = r#"interface "ax0" { ax25 { port "vhf"; id "KZ2X-1"; }; }"#;

pub struct Station {
    pub lsockemud: Daemon,
    pub recorder: Recorder,
    _served: Packetd,
    _packetd: Runtime,
}

impl Station {
    pub fn start(circuits: Option<Established>) -> Self {
        let station = Self::serving(INTERFACES, "ax0");
        station.recorder.circuits_as(circuits);
        station
    }

    pub fn serving(interfaces: &str, ready: &str) -> Self {
        let packetd = Runtime::new().unwrap();
        let (double, recorder) = Double::recording();
        recorder.identity_as(at_every_interface());
        let served = packetd.block_on(Packetd::serve(double));
        let lsockemud = Daemon::start(&served, interfaces, ready);
        Self { lsockemud, recorder, _served: served, _packetd: packetd }
    }

    pub fn run(&self, linking: Linking, arguments: &[&Path]) -> Running {
        SOURCES.build("calls.c", linking).start(self.lsockemud.path(), arguments)
    }
}

pub fn at_every_interface() -> Identity {
    let node = Node { id: id("KZ2X"), alias: None, addresses: [id("KZ2X-2")].into() };
    let rose = rose::wire::Node {
        ax25: id("KZ2X"),
        address: "3100123456".parse::<Address>().unwrap(),
        coverage: Vec::new(),
        far_ends: Default::default(),
    };
    Identity { netrom: Some(node), rose: Some(rose), ..Identity::default() }
}

pub fn until(check: impl Fn() -> bool) {
    testkit::wait::polled(PATIENCE, || check().then_some(()))
        .expect("the double records what is wanted");
}

pub fn established() -> Established {
    Established {
        remote: id("N0CALL"),
        local: id("KZ2X-7"),
        via: Digipeaters::new(vec![id("G4KLX")]).unwrap(),
        effective: Effective {
            version: Some(Version::V2_0),
            modulus: None,
            window: 4,
            n1: 256,
            paclen: 256,
            pid: 0xf0,
            compression: false,
        },
        largest_packet: 256,
        link: Link {
            port: "vhf".parse::<port::Name>().unwrap(),
            medium: Medium::Wire,
            bit_rate: 1200,
            largest_frame: 330,
        },
    }
}

pub fn interrupted_while_placed(
    station: &Station,
    mode: &str,
    placed: impl Fn(&Recorder) -> usize,
    placing: &str,
) {
    for (call, (signal, first)) in
        [(libc::SIGUSR1, placing), (libc::SIGUSR2, "EINTR")].into_iter().enumerate()
    {
        let mut program = station.run(Linking::Linked, &[Path::new(mode)]);
        until(|| placed(&station.recorder) == call + 1);
        program.signal_asleep(signal);
        let interrupted = format!(
            "socket: descriptor EDOM\n\
             bind: 0 EDOM\n\
             \x20 signaled\n\
             connect: -1 {first}\n\
             connect: -1 {placing}\n\
             poll: 0 EDOM\n\
             \x20 revents:\n\
             \x20 waiting\n"
        );
        program.printed(&interrupted);
        station.recorder.connects_held(call);
        let expected = format!(
            "{interrupted}\
             poll: 1 EDOM\n\
             \x20 revents: POLLOUT\n\
             connect: 0 EDOM\n\
             write: 6 EDOM\n\
             close: 0 EDOM\n"
        );
        assert_eq!(program.output(), expected);
        until(|| station.recorder.written(call) == [Bytes::from_static(b"hello\r")]);
        until(|| station.recorder.disconnects(call) == 1);
    }
}

#[test]
fn a_blocking_ax25_connect_a_signal_interrupts_is_einprogress_or_eintr_from_lsockemud_too() {
    let station = Station::start(Some(established()));
    station.recorder.hold_calls();
    let placed = |recorder: &Recorder| recorder.connects().len();
    interrupted_while_placed(&station, "interrupted", placed, "EINPROGRESS");
}

#[test]
fn a_signal_left_to_its_default_ends_a_process_in_connect_and_lsockemud_gives_its_call_up() {
    let station = Station::start(Some(established()));
    station.recorder.hold_calls();
    let program = station.run(Linking::Linked, &[Path::new("blocking")]);
    until(|| station.recorder.connects().len() == 1);
    program.signal_asleep(libc::SIGTERM);
    assert_eq!(program.killed_by(libc::SIGTERM), "socket: descriptor EDOM\nbind: 0 EDOM\n");
    until(|| !station.recorder.rejects().is_empty());
    let descriptor = Bytes::from_static(&[b'd', 0, 0, 0, 0, 0, 0, 0, 3]);
    let dialed = v1::ax25::Dialed { descriptor };
    let call = Some(v1::ax25::reject::Call::Dialed(dialed));
    let protocol = Some(v1::reject_request::Protocol::Ax25(v1::ax25::Reject { call }));
    assert_eq!(station.recorder.rejects(), [v1::RejectRequest { protocol }]);
}

fn address(callsign: &str) -> v1::ax25::Address {
    v1::ax25::Address { callsign: callsign.to_owned(), ssid: 0 }
}

fn option(value: v1::ax25::option::Value) -> v1::ax25::Option {
    v1::ax25::Option { value: Some(value) }
}

fn seconds(seconds: i64) -> prost_types::Duration {
    prost_types::Duration { seconds, nanos: 0 }
}

fn placed(options: Vec<v1::ax25::Option>) -> Vec<v1::ax25::ConnectRequest> {
    let descriptor = Bytes::from_static(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1]);
    let dial = v1::ax25::Dial {
        destination: Some(address("N0CALL")),
        ssid: None,
        via: vec![address("G4KLX")],
        port: Some("vhf".to_owned()),
        mode: None,
        options,
        source: None,
        behind: vec![],
    };
    let endpoint = Some(v1::ax25::Endpoint { descriptor });
    vec![v1::ax25::ConnectRequest { endpoint, dial: Some(dial) }]
}

pub fn text() -> Vec<v1::ax25::Option> {
    vec![option(v1::ax25::option::Value::Pid(0xf0))]
}

pub fn answered(recorder: &Recorder) {
    until(|| recorder.written(0) == [Bytes::from_static(b"hello\r")]);
    recorder.send_on(0, Bytes::from_static(b"welcome\r"));
}

fn blocking_client(linking: Linking) {
    let station = Station::start(Some(established()));
    let program = station.run(linking, &[Path::new("blocking")]);
    answered(&station.recorder);
    let expected = "socket: descriptor EDOM\n\
                    bind: 0 EDOM\n\
                    connect: 0 EDOM\n\
                    write: 6 EDOM\n\
                    read: 8 EDOM\n\
                    \x20 | welcome\n\
                    close: 0 EDOM\n";
    assert_eq!(program.output(), expected);
    until(|| station.recorder.disconnects(0) == 1);
    assert_eq!(station.recorder.connects(), placed(text()));
}

#[test]
fn a_blocking_client_connects_through_lsockemud_exchanges_a_line_and_disconnects() {
    blocking_client(Linking::Linked);
}

#[test]
fn a_blocking_client_preloaded_connects_through_lsockemud_and_exchanges_a_line() {
    blocking_client(Linking::Preloaded);
}

#[test]
fn a_blocking_client_linked_statically_connects_through_lsockemud_and_exchanges_a_line() {
    blocking_client(Linking::Static);
}

fn nonblocking_client(linking: Linking) {
    let station = Station::start(Some(established()));
    station.recorder.hold_calls();
    let mut program = station.run(linking, &[Path::new("nonblocking")]);
    until(|| station.recorder.connects().len() == 1);
    let held = "socket: descriptor EDOM\n\
                bind: 0 EDOM\n\
                fcntl: 0 EDOM\n\
                connect: -1 EINPROGRESS\n\
                poll(0): 0 EDOM\n\
                \x20 revents:\n";
    program.printed(held);
    station.recorder.connects_held(0);
    answered(&station.recorder);
    let connected = "poll: 1 EDOM\n\
                    \x20 revents: POLLOUT\n\
                    getsockopt(SOL_SOCKET, SO_ERROR): 0 EDOM\n\
                    \x20 error: 0\n\
                    fcntl: 0 EDOM\n\
                    write: 6 EDOM\n\
                    read: 8 EDOM\n\
                    \x20 | welcome\n\
                    close: 0 EDOM\n";
    assert_eq!(program.output(), format!("{held}{connected}"));
    until(|| station.recorder.disconnects(0) == 1);
    assert_eq!(station.recorder.connects(), placed(text()));
}

#[test]
fn a_nonblocking_connect_is_einprogress_and_the_socket_writable_only_once_the_call_connects() {
    nonblocking_client(Linking::Linked);
}

#[test]
fn a_nonblocking_connect_preloaded_is_einprogress_and_writable_once_the_call_connects() {
    nonblocking_client(Linking::Preloaded);
}

#[test]
fn a_nonblocking_connect_linked_statically_is_einprogress_and_writable_once_connected() {
    nonblocking_client(Linking::Static);
}

#[test]
fn a_nonblocking_connect_the_far_end_refuses_is_writable_with_so_error_econnrefused_once() {
    let station = Station::start(None);
    let program = station.run(Linking::Linked, &[Path::new("refused")]);
    let expected = "socket: descriptor EDOM\n\
                    bind: 0 EDOM\n\
                    fcntl: 0 EDOM\n\
                    connect: -1 EINPROGRESS\n\
                    poll: 1 EDOM\n\
                    \x20 revents: POLLOUT\n\
                    getsockopt(SOL_SOCKET, SO_ERROR): 0 EDOM\n\
                    \x20 error: ECONNREFUSED\n\
                    getsockopt(SOL_SOCKET, SO_ERROR): 0 EDOM\n\
                    \x20 error: 0\n\
                    close: 0 EDOM\n";
    assert_eq!(program.output(), expected);
    assert_eq!(station.recorder.connects(), placed(text()));
}

#[test]
fn each_sol_ax25_option_reads_back_as_set_and_the_call_carries_the_circuits_settings() {
    let station = Station::start(Some(established()));
    let program = station.run(Linking::Linked, &[Path::new("options")]);
    let expected = "socket: descriptor EDOM\n\
                    setsockopt(SOL_AX25, SO_BINDTODEVICE, ax0): 0 EDOM\n\
                    getsockopt(SOL_AX25, SO_BINDTODEVICE): 0 EDOM\n\
                    \x20 ax0\n\
                    setsockopt(SOL_AX25, AX25_WINDOW, 3): 0 EDOM\n\
                    getsockopt(SOL_AX25, AX25_WINDOW): 0 EDOM\n\
                    \x20 3\n\
                    setsockopt(SOL_AX25, AX25_T1, 10): 0 EDOM\n\
                    getsockopt(SOL_AX25, AX25_T1): 0 EDOM\n\
                    \x20 10\n\
                    setsockopt(SOL_AX25, AX25_N2, 12): 0 EDOM\n\
                    getsockopt(SOL_AX25, AX25_N2): 0 EDOM\n\
                    \x20 12\n\
                    setsockopt(SOL_AX25, AX25_T3, 300): 0 EDOM\n\
                    getsockopt(SOL_AX25, AX25_T3): 0 EDOM\n\
                    \x20 300\n\
                    setsockopt(SOL_AX25, AX25_T2, 3): 0 EDOM\n\
                    getsockopt(SOL_AX25, AX25_T2): 0 EDOM\n\
                    \x20 3\n\
                    setsockopt(SOL_AX25, AX25_BACKOFF, 2): 0 EDOM\n\
                    getsockopt(SOL_AX25, AX25_BACKOFF): 0 EDOM\n\
                    \x20 2\n\
                    setsockopt(SOL_AX25, AX25_EXTSEQ, 1): 0 EDOM\n\
                    getsockopt(SOL_AX25, AX25_EXTSEQ): 0 EDOM\n\
                    \x20 1\n\
                    setsockopt(SOL_AX25, AX25_PIDINCL, 1): 0 EDOM\n\
                    getsockopt(SOL_AX25, AX25_PIDINCL): 0 EDOM\n\
                    \x20 1\n\
                    setsockopt(SOL_AX25, AX25_IDLE, 20): 0 EDOM\n\
                    getsockopt(SOL_AX25, AX25_IDLE): 0 EDOM\n\
                    \x20 20\n\
                    setsockopt(SOL_AX25, AX25_PACLEN, 128): 0 EDOM\n\
                    getsockopt(SOL_AX25, AX25_PACLEN): 0 EDOM\n\
                    \x20 128\n\
                    setsockopt(SOL_AX25, AX25_IAMDIGI, 1): 0 EDOM\n\
                    getsockopt(SOL_AX25, AX25_IAMDIGI): 0 EDOM\n\
                    \x20 1\n\
                    bind: 0 EDOM\n\
                    connect: 0 EDOM\n\
                    close: 0 EDOM\n";
    assert_eq!(program.output(), expected);
    let settings = vec![
        option(v1::ax25::option::Value::EveryPid(true)),
        option(v1::ax25::option::Value::Window(3)),
        option(v1::ax25::option::Value::T1(seconds(10))),
        option(v1::ax25::option::Value::T2(seconds(3))),
        option(v1::ax25::option::Value::T3(seconds(300))),
        option(v1::ax25::option::Value::N2(12)),
        option(v1::ax25::option::Value::Idle(seconds(1200))),
        option(v1::ax25::option::Value::Version(v1::ax25::Version::Version22.into())),
        option(v1::ax25::option::Value::Paclen(128)),
    ];
    assert_eq!(station.recorder.connects(), placed(settings));
}

pub const STREAM_SOCKET: &str = "socket: descriptor EDOM\n\
                                 getsockopt(SOL_SOCKET, SO_TYPE): 0 EDOM\n\
                                 \x20 SOCK_STREAM\n";

pub const STREAMED: &str = "bind: 0 EDOM\n\
                            connect: 0 EDOM\n\
                            write: 6 EDOM\n\
                            recv(MSG_WAITALL): 3 EDOM\n\
                            \x20 | wel\n\
                            recv(MSG_WAITALL): 5 EDOM\n\
                            \x20 | come\n\
                            poll: 1 EDOM\n\
                            \x20 revents: POLLIN POLLHUP\n\
                            read: -1 ENOTCONN\n\
                            close: 0 EDOM\n";

fn streamed(linking: Linking) {
    let station = Station::start(Some(established()));
    let program = station.run(linking, &[Path::new("stream")]);
    answered(&station.recorder);
    station.recorder.close(0);
    let expected = format!(
        "{STREAM_SOCKET}\
         setsockopt(SOL_AX25, SO_BINDTODEVICE, ax0): 0 EDOM\n\
         getsockopt(SOL_AX25, SO_BINDTODEVICE): 0 EDOM\n\
         \x20 ax0\n\
         setsockopt(SOL_AX25, AX25_PIDINCL, 1): -1 ENOPROTOOPT\n\
         getsockopt(SOL_AX25, AX25_PIDINCL): -1 ENOPROTOOPT\n\
         \x20 -1\n\
         setsockopt(SOL_AX25, AX25_PACLEN, 128): 0 EDOM\n\
         getsockopt(SOL_AX25, AX25_PACLEN): 0 EDOM\n\
         \x20 128\n\
         {STREAMED}"
    );
    assert_eq!(program.output(), expected);
    let settings = vec![
        option(v1::ax25::option::Value::Pid(0xf0)),
        option(v1::ax25::option::Value::Stream(true)),
        option(v1::ax25::option::Value::Paclen(128)),
    ];
    assert_eq!(station.recorder.connects(), placed(settings));
}

#[test]
fn an_ax25_stream_socket_places_a_stream_call_reads_a_line_in_parts_and_then_its_end() {
    streamed(Linking::Linked);
}

#[test]
fn an_ax25_stream_socket_preloaded_places_a_stream_call_and_reads_a_line_in_parts() {
    streamed(Linking::Preloaded);
}

#[test]
fn an_ax25_stream_socket_linked_statically_places_a_stream_call_and_reads_a_line_in_parts() {
    streamed(Linking::Static);
}

#[test]
fn getsockname_and_getpeername_of_a_connected_socket_are_its_callsigns_and_digipeaters() {
    let station = Station::start(Some(established()));
    let program = station.run(Linking::Linked, &[Path::new("names")]);
    let expected = "socket: descriptor EDOM\n\
                    bind: 0 EDOM\n\
                    connect: 0 EDOM\n\
                    getsockname: 0 EDOM\n\
                    \x20 length: 72\n\
                    \x20 KZ2X-7 via KZ2X-1\n\
                    getpeername: 0 EDOM\n\
                    \x20 length: 72\n\
                    \x20 N0CALL via G4KLX\n\
                    close: 0 EDOM\n";
    assert_eq!(program.output(), expected);
}

fn peer(linking: Linking) {
    let station = Station::start(Some(established()));
    let program = station.run(linking, &[Path::new("peer")]);
    until(|| station.recorder.connects().len() == 1);
    station.recorder.send_on(0, Bytes::from_static(b"welcome\r"));
    let expected = "socket: descriptor EDOM\n\
                    bind: 0 EDOM\n\
                    connect: 0 EDOM\n\
                    recvfrom: 8 EDOM\n\
                    \x20 length: 72\n\
                    \x20 N0CALL via G4KLX\n\
                    \x20 | welcome\n\
                    close: 0 EDOM\n";
    assert_eq!(program.output(), expected);
}

#[test]
fn recvfrom_on_a_connected_socket_gives_the_packet_and_the_peers_callsign_and_digipeaters() {
    peer(Linking::Linked);
}

#[test]
fn recvfrom_on_a_connected_socket_preloaded_gives_the_peers_callsign_and_digipeaters() {
    peer(Linking::Preloaded);
}

#[test]
fn recvfrom_on_a_connected_socket_linked_statically_gives_the_peers_callsign_and_digipeaters() {
    peer(Linking::Static);
}

#[test]
fn a_program_not_linked_with_the_library_copies_a_line_on_the_connected_socket_as_its_stdio() {
    let station = Station::start(Some(established()));
    let copier = SOURCES.build("copy.c", Linking::NotLinked);
    let arguments = [Path::new("handed-off"), copier.executable()];
    let program = station.run(Linking::Linked, &arguments);
    until(|| station.recorder.connects().len() == 1);
    station.recorder.send_on(0, Bytes::from_static(b"ping\r"));
    until(|| station.recorder.written(0) == [Bytes::from_static(b"ping\r")]);
    let expected = "socket: descriptor EDOM\n\
                    bind: 0 EDOM\n\
                    connect: 0 EDOM\n\
                    waitpid: 1 EDOM\n\
                    \x20 exit: 0\n\
                    close: 0 EDOM\n";
    assert_eq!(program.output(), expected);
    until(|| station.recorder.disconnects(0) == 1);
}

#[test]
fn the_far_end_disconnecting_makes_a_read_enotconn_and_a_later_write_epipe() {
    let station = Station::start(Some(established()));
    let program = station.run(Linking::Linked, &[Path::new("far-end")]);
    until(|| station.recorder.connects().len() == 1);
    station.recorder.close(0);
    let expected = "socket: descriptor EDOM\n\
                    bind: 0 EDOM\n\
                    connect: 0 EDOM\n\
                    read: -1 ENOTCONN\n\
                    write: -1 EPIPE\n\
                    close: 0 EDOM\n";
    assert_eq!(program.output(), expected);
    assert_eq!(station.recorder.written(0), Vec::<Bytes>::new());
}

pub const ENDED: &str = "socket: descriptor EDOM\n\
                         bind: 0 EDOM\n\
                         connect: 0 EDOM\n\
                         read: 5 EDOM\n\
                         \x20 | last\n\
                         read: -1 ENOTCONN\n\
                         recv: -1 ENOTCONN\n\
                         recv(MSG_PEEK): -1 ENOTCONN\n\
                         readv: -1 ENOTCONN\n\
                         recvfrom: -1 ENOTCONN\n\
                         recvmsg: -1 ENOTCONN\n\
                         recvmmsg: -1 ENOTCONN\n\
                         read: -1 ENOTCONN\n\
                         close: 0 EDOM\n";

fn ended(program: &Program) -> String {
    let station = Station::start(Some(established()));
    let running = program.start(station.lsockemud.path(), &[Path::new("ended")]);
    until(|| station.recorder.connects().len() == 1);
    station.recorder.send_on(0, Bytes::from_static(b"last\r"));
    station.recorder.close(0);
    running.output()
}

#[test]
fn once_the_far_end_disconnects_each_receive_reads_what_came_first_and_then_enotconn() {
    assert_eq!(ended(&SOURCES.build("calls.c", Linking::Linked)), ENDED);
}

#[test]
fn once_the_far_end_disconnects_each_receive_preloaded_is_enotconn() {
    assert_eq!(ended(&SOURCES.build("calls.c", Linking::Preloaded)), ENDED);
}

#[test]
fn once_the_far_end_disconnects_each_receive_linked_statically_is_enotconn() {
    assert_eq!(ended(&SOURCES.build("calls.c", Linking::Static)), ENDED);
}

#[test]
fn once_the_far_end_disconnects_each_fortified_receive_is_enotconn() {
    assert_eq!(ended(&SOURCES.build_with("calls.c", Linking::Linked, &FORTIFIED)), ENDED);
}

#[test]
fn once_the_far_end_disconnects_each_fortified_receive_preloaded_is_enotconn() {
    assert_eq!(ended(&SOURCES.build_with("calls.c", Linking::Preloaded, &FORTIFIED)), ENDED);
}

#[test]
fn once_the_far_end_disconnects_each_fortified_receive_linked_statically_is_enotconn() {
    assert_eq!(ended(&SOURCES.build_with("calls.c", Linking::Static, &FORTIFIED)), ENDED);
}

#[test]
fn a_fortified_read_or_recv_whose_length_is_not_constant_calls_the_checking_forms() {
    let program = SOURCES.build_with("calls.c", Linking::Linked, &FORTIFIED);
    let nm = Command::new("nm")
        .args(["--undefined-only", "--just-symbols"])
        .arg(program.executable())
        .env("LC_ALL", "C")
        .output()
        .expect("nm runs");
    let symbols = String::from_utf8(nm.stdout).unwrap();
    let receives: Vec<&str> = symbols
        .lines()
        .filter(|symbol| {
            let name = symbol.trim_start_matches('_');
            name.starts_with("read") || name.starts_with("recv")
        })
        .collect();
    let expected =
        ["__read_chk", "__recv_chk", "read", "readv", "recv", "recvfrom", "recvmmsg", "recvmsg"];
    assert_eq!(receives, expected);
}

fn overflowing(mode: &str) -> String {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("lsockemud.sock");
    let program = SOURCES.build_with("calls.c", Linking::Linked, &FORTIFIED);
    program.start(&missing, &[Path::new(mode)]).aborted()
}

#[test]
fn a_fortified_read_longer_than_its_buffer_ends_the_program_as_the_c_library_does() {
    assert_eq!(overflowing("read-overflow"), "*** buffer overflow detected ***: terminated\n");
}

#[test]
fn a_fortified_recv_longer_than_its_buffer_ends_the_program_as_the_c_library_does() {
    assert_eq!(overflowing("recv-overflow"), "*** buffer overflow detected ***: terminated\n");
}

pub fn waited(error: &str) -> String {
    format!(
        "socket: descriptor EDOM\n\
         bind: 0 EDOM\n\
         connect: 0 EDOM\n\
         read (waiting): -1 {error}\n\
         read: -1 ENOTCONN\n\
         getsockopt(SOL_SOCKET, SO_ERROR): 0 EDOM\n\
         \x20 error: 0\n\
         close: 0 EDOM\n"
    )
}

pub fn read_once_readable(error: &str) -> String {
    format!(
        "socket: descriptor EDOM\n\
         bind: 0 EDOM\n\
         connect: 0 EDOM\n\
         poll: 1 EDOM\n\
         \x20 revents: POLLIN\n\
         read: -1 ENOTCONN\n\
         getsockopt(SOL_SOCKET, SO_ERROR): 0 EDOM\n\
         \x20 error: {error}\n\
         getsockopt(SOL_SOCKET, SO_ERROR): 0 EDOM\n\
         \x20 error: 0\n\
         close: 0 EDOM\n"
    )
}

pub fn until_a_thread_waits_in_read(program: &Running) {
    let tasks = format!("/proc/{}/task", program.id());
    let reading = libc::SYS_read.to_string();
    until(|| {
        std::fs::read_dir(&tasks).unwrap().any(|task| {
            let syscall = std::fs::read_to_string(task.unwrap().path().join("syscall"));
            syscall.is_ok_and(|syscall| syscall.split_whitespace().next() == Some(&reading))
        })
    });
}

fn ended_while_waiting(end: impl FnOnce(&Recorder)) -> String {
    let station = Station::start(Some(established()));
    let program = station.run(Linking::Linked, &[Path::new("waiting")]);
    until(|| station.recorder.connects().len() == 1);
    until_a_thread_waits_in_read(&program);
    end(&station.recorder);
    program.output()
}

fn ended_before_reading(end: impl FnOnce(&Recorder)) -> String {
    let station = Station::start(Some(established()));
    let program = station.run(Linking::Linked, &[Path::new("readable")]);
    until(|| station.recorder.connects().len() == 1);
    end(&station.recorder);
    program.output()
}

#[test]
fn an_orderly_disconnect_is_enotconn_to_a_read_already_waiting() {
    assert_eq!(ended_while_waiting(|recorder| recorder.close(0)), waited("ENOTCONN"));
}

#[test]
fn an_orderly_disconnect_is_enotconn_to_a_read_begun_after_it_and_leaves_no_error() {
    assert_eq!(ended_before_reading(|recorder| recorder.close(0)), read_once_readable("0"));
}

#[test]
fn a_circuit_that_times_out_is_etimedout_once_to_a_read_already_waiting() {
    let timed_out = |recorder: &Recorder| recorder.ends(0, Cause::Protocol(Ended::TimedOut));
    assert_eq!(ended_while_waiting(timed_out), waited("ETIMEDOUT"));
}

#[test]
fn a_circuit_that_times_out_is_enotconn_to_a_read_begun_after_and_so_error_etimedout_once() {
    let timed_out = |recorder: &Recorder| recorder.ends(0, Cause::Protocol(Ended::TimedOut));
    assert_eq!(ended_before_reading(timed_out), read_once_readable("ETIMEDOUT"));
}

#[test]
fn a_circuit_the_far_end_resets_is_econnreset_once_to_a_read_already_waiting() {
    let reset = |recorder: &Recorder| recorder.ends(0, Cause::Protocol(Ended::Reset));
    assert_eq!(ended_while_waiting(reset), waited("ECONNRESET"));
}

const CANCELLED: &str = "pthread_join: 0 EDOM\n\
                         \x20 cancelled: 1\n";

fn cancelled_on_a_pipe(linking: Linking) -> String {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("lsockemud.sock");
    let program = SOURCES.build("calls.c", linking);
    program.start(&missing, &[Path::new("cancelled-on-a-pipe")]).output()
}

#[test]
fn a_thread_blocked_in_read_on_a_pipe_is_cancelled_by_pthread_cancel() {
    assert_eq!(cancelled_on_a_pipe(Linking::Linked), CANCELLED);
}

#[test]
fn a_thread_blocked_in_read_on_a_pipe_preloaded_is_cancelled_by_pthread_cancel() {
    assert_eq!(cancelled_on_a_pipe(Linking::Preloaded), CANCELLED);
}

#[test]
fn a_thread_blocked_in_read_on_a_pipe_linked_statically_is_cancelled_by_pthread_cancel() {
    assert_eq!(cancelled_on_a_pipe(Linking::Static), CANCELLED);
}

fn cancelled_on_a_socket(linking: Linking) -> String {
    let station = Station::start(Some(established()));
    station.run(linking, &[Path::new("cancelled-on-a-socket")]).output()
}

fn connected_then_cancelled() -> String {
    format!(
        "socket: descriptor EDOM\n\
         bind: 0 EDOM\n\
         connect: 0 EDOM\n\
         {CANCELLED}\
         close: 0 EDOM\n"
    )
}

#[test]
fn a_thread_blocked_in_read_on_a_connected_socket_is_cancelled_by_pthread_cancel() {
    assert_eq!(cancelled_on_a_socket(Linking::Linked), connected_then_cancelled());
}

#[test]
fn a_thread_blocked_in_read_on_a_connected_socket_preloaded_is_cancelled() {
    assert_eq!(cancelled_on_a_socket(Linking::Preloaded), connected_then_cancelled());
}

#[test]
fn a_thread_blocked_in_read_on_a_connected_socket_linked_statically_is_cancelled() {
    assert_eq!(cancelled_on_a_socket(Linking::Static), connected_then_cancelled());
}

const ROUNDS: usize = 50;

#[test]
fn a_program_reading_while_the_far_end_disconnects_never_reads_0() {
    let station = Station::start(Some(established()));
    let rounds = ROUNDS.to_string();
    let arguments = [Path::new("read-until-ended"), Path::new(&rounds)];
    let program = station.run(Linking::Linked, &arguments);
    for round in 0..ROUNDS {
        until(|| station.recorder.connects().len() == round + 1);
        for _ in 0..3 {
            station.recorder.send_on(round, Bytes::from_static(b"data\r"));
        }
        station.recorder.close(round);
    }
    assert_eq!(program.output(), "packets: 150 zeros: 0 ENOTCONN: 50\n");
}

#[test]
fn a_read_of_nothing_once_lsockemud_has_stopped_is_enotconn() {
    let mut station = Station::start(Some(established()));
    let mut program = station.run(Linking::Linked, &[Path::new("lsockemud-stopped")]);
    program.printed("socket: descriptor EDOM\nbind: 0 EDOM\nconnect: 0 EDOM\n");
    station.lsockemud.stop();
    let expected = "socket: descriptor EDOM\n\
                    bind: 0 EDOM\n\
                    connect: 0 EDOM\n\
                    read: -1 ENOTCONN\n\
                    close: 0 EDOM\n";
    assert_eq!(program.output(), expected);
}

#[test]
fn a_read_of_nothing_whose_question_lsockemud_never_answers_is_enotconn() {
    let lsockemud = script::Lsockemud::listen();
    let program = SOURCES
        .build("calls.c", Linking::Linked)
        .start(lsockemud.path(), &[Path::new("answer-lost")]);
    let socket = script::Socket::new(Family::Ax25, Kind::Seqpacket);
    let created = Request::Socket { domain: 3, kind: 5, protocol: 0 };
    let done = Reply::Done { result: 0, data: Vec::new() };
    lsockemud.asked(created).alone().attaching(&done, &socket.program);
    drop(socket);
    drop(lsockemud.asked_an_empty_read(false));
    let expected = "socket: descriptor EDOM\n\
                    read: -1 ENOTCONN\n";
    assert_eq!(program.output(), expected);
}

#[test]
fn an_empty_packet_on_a_connected_socket_reads_as_0() {
    let station = Station::start(Some(established()));
    let program = station.run(Linking::Linked, &[Path::new("empty-packet")]);
    until(|| station.recorder.connects().len() == 1);
    station.recorder.send_on(0, Bytes::new());
    until(|| station.recorder.written(0) == [Bytes::from_static(b"got\r")]);
    let expected = "socket: descriptor EDOM\n\
                    bind: 0 EDOM\n\
                    connect: 0 EDOM\n\
                    read: 0 EDOM\n\
                    write: 4 EDOM\n\
                    close: 0 EDOM\n";
    assert_eq!(program.output(), expected);
}

const TIMERS_AND_RETRIES: &str = "  n2 10 n2count 0\n\
                          \x20 t1 10 t1timer 0\n\
                          \x20 t2 3 t2timer 0\n\
                          \x20 t3 300 t3timer 0\n\
                          \x20 idle 0 idletimer 0\n";

fn info(flags: &[&str]) -> String {
    let station = Station::start(Some(established()));
    station.recorder.figures_as(Some(Figures { unsent: 2, window: 1, ..Figures::default() }));
    let program = SOURCES.build_with("info.c", Linking::Linked, flags);
    let output = program.start(station.lsockemud.path(), &[]).output();
    until(|| station.recorder.disconnects(0) == 1);
    output
}

#[test]
fn siocax25getinfo_with_glibcs_header_gives_its_thirteen_fields_before_and_once_connected() {
    let expected = format!(
        "socket: descriptor EDOM\n\
         bind: 0 EDOM\n\
         ioctl(SIOCAX25GETINFO): 0 EDOM\n\
         {TIMERS_AND_RETRIES}\
         \x20 state 0\n\
         \x20 rcv_q 0 snd_q 0\n\
         connect: 0 EDOM\n\
         ioctl(SIOCAX25GETINFO): 0 EDOM\n\
         {TIMERS_AND_RETRIES}\
         \x20 state 3\n\
         \x20 rcv_q 0 snd_q 2\n\
         close: 0 EDOM\n"
    );
    assert_eq!(info(&[]), expected);
}

#[test]
fn siocax25getinfo_with_the_kernels_header_gives_its_nineteen_fields_before_and_once_connected() {
    let expected = format!(
        "socket: descriptor EDOM\n\
         bind: 0 EDOM\n\
         ioctl(SIOCAX25GETINFO): 0 EDOM\n\
         {TIMERS_AND_RETRIES}\
         \x20 state 0\n\
         \x20 rcv_q 0 snd_q 0\n\
         \x20 vs 0 vr 0 va 0 vs_max 0\n\
         \x20 paclen 256\n\
         \x20 window 2\n\
         connect: 0 EDOM\n\
         ioctl(SIOCAX25GETINFO): 0 EDOM\n\
         {TIMERS_AND_RETRIES}\
         \x20 state 3\n\
         \x20 rcv_q 0 snd_q 2\n\
         \x20 vs 0 vr 0 va 0 vs_max 0\n\
         \x20 paclen 256\n\
         \x20 window 4\n\
         close: 0 EDOM\n"
    );
    assert_eq!(info(&["-DKERNEL_HEADER"]), expected);
}
