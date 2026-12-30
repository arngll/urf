// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use rax25_wire::{Call, Monotonic, Reply};
use rustix::io::Errno;
use urf::ax25::wire::NeighborLinked;
use urf::packet;
use urf::packet::calls::{Bind, Cause as Failure, CircuitStatus, Figures, SequenceNumbers};
use urf::packet::link::{Link as Medium, Medium as Wire};
use urf::packet::wire::{Bounded, Local, Settings, State as CircuitState, Via};
use urf::port;
use urf::rose;
use urf::rose::codec::packet::Lci;
use urf::rose::wire::{Caller, Cleared, Dial, Digipeaters, Node, Setting, UserData};
use urf::station::testing::id;
use urf::station::wire::Identity;

use super::*;
use crate::linux::proc::{NeighborNumbers, RoseRouting};
use crate::names::Protocol as _;
use crate::pair::{Cookie, Inode};
use crate::routes::Change;
use crate::socket::Reading;
use crate::testing::addresses::{
    FAR, G4KLX, G4KLX_WRITTEN, KZ2X_1, KZ2X_1_WRITTEN, N0CALL_7, N0CALL_7_WRITTEN, NULL, ROSE0,
};
use crate::testing::calls::{bind, connect, connect_nonblocking, getsockopt, ioctl, listen};
use crate::testing::connection::{answered, decide, done, int, refused};
use crate::testing::{configured, interfaces};

const ROSE_FAMILY: [u8; 2] = [0x0b, 0x00];
const PADDING: [u8; 2] = [0, 0];

const SOL_SOCKET: i32 = 1;
const SOL_AX25_LEVEL: i32 = 257;
const SOL_ROSE_LEVEL: i32 = 260;
const ROSE_DEFER: i32 = 1;
const ROSE_T1: i32 = 2;
const ROSE_T2: i32 = 3;
const ROSE_T3: i32 = 4;
const ROSE_IDLE: i32 = 5;
const ROSE_QBITINCL: i32 = 6;
const ROSE_HOLDBACK: i32 = 7;
const SO_TYPE: i32 = 3;
const SO_ERROR: i32 = 4;
const SO_RCVBUF: i32 = 8;
const SO_ACCEPTCONN: i32 = 30;
const SO_PROTOCOL: i32 = 38;
const SO_DOMAIN: i32 = 39;

const SIOCRSGCAUSE: u64 = 0x89e0;
const SIOCRSSCAUSE: u64 = 0x89e1;
const SIOCRSSL2CALL: u64 = 0x89e2;
const SIOCRSACCEPT: u64 = 0x89e3;
const SIOCRSCLRRT: u64 = 0x89e4;
const SIOCRSGL2CALL: u64 = 0x89e5;
const SIOCRSGFACILITIES: u64 = 0x89e6;
const SIOCAX25GETINFO: u64 = 0x89ed;

const NO_ROSE: &str = r#"interface "ax0" { ax25 { port "vhf"; id "KZ2X-1"; }; }
"#;

const TWO_ROSE: &str = r#"interface "ax0" { ax25 { port "vhf"; id "KZ2X-1"; }; }
interface "rose1" { rose { address "3100999999"; }; }
interface "rose0" { rose { address "3100123456"; }; }
"#;

fn decide_as(
    socket: &mut Connection,
    call: Call,
    association: Association,
) -> Decision<Connection> {
    socket.decide(call, association, Privilege::Unprivileged, &interfaces())
}

fn short(address: [u8; 5], call: [u8; 7]) -> Vec<u8> {
    [&ROSE_FAMILY[..], &address, &call, &PADDING, &[0; 4], &[0; 8]].concat()
}

fn full(address: [u8; 5], call: [u8; 7], digipeaters: &[[u8; 7]]) -> Vec<u8> {
    let count = digipeaters.len() as u32;
    let mut octets = [&ROSE_FAMILY[..], &address, &call, &PADDING, &count.to_le_bytes()].concat();
    octets.extend(digipeaters.iter().flatten());
    octets.resize(64, 0);
    octets
}

fn setsockopt(name: i32, value: u32) -> Call {
    Call::SetSockOpt { level: SOL_ROSE_LEVEL, name, value: value.to_le_bytes().to_vec() }
}

fn rose(digits: &str) -> urf::rose::Address {
    digits.parse().unwrap()
}

fn station(digits: &str, call: &str) -> Station {
    Station { address: rose(digits), ax25: id(call) }
}

fn name(digits: &str, call: &str) -> Name {
    Name::Station(station(digits, call))
}

fn every_callsign_at(digits: &str) -> Name {
    Name::Address(rose(digits))
}

fn read(octets: &[u8]) -> Sockaddr {
    Sockaddr::read(octets).unwrap()
}

fn hold(octets: &[u8], call: &str, state: State) -> Hold {
    Hold { name: name("3100123456", call), sockaddr: read(octets), state }
}

fn path(hops: &[&str]) -> rose::wire::Path {
    Via::new(hops.iter().copied().map(id).collect()).unwrap()
}

fn place(from: Name, called: Option<&str>, via: &[&str], options: Vec<Setting>) -> Place<Rose> {
    let dial = Dial {
        destination: rose("3100765432"),
        called: called.map(id),
        via: Digipeaters::called_side(path(via)),
        options: Settings::new(options).unwrap(),
        user_data: UserData::default(),
    };
    Place { from: Origin::Held(from), dial }
}

fn bound() -> Connection {
    let mut socket = Connection::new(CircuitKind::Packet);
    let Decision::Hold(held) = decide(&mut socket, bind(short(ROSE0, KZ2X_1))) else {
        panic!("bind held no name");
    };
    assert_eq!(socket.bound(held), Reply::Done { result: 0, data: Vec::new() });
    socket
}

fn bound_through(digipeaters: &[[u8; 7]]) -> Connection {
    let mut socket = Connection::new(CircuitKind::Packet);
    let Decision::Hold(held) = decide(&mut socket, bind(full(ROSE0, KZ2X_1, digipeaters))) else {
        panic!("bind held no name");
    };
    assert_eq!(socket.bound(held), Reply::Done { result: 0, data: Vec::new() });
    socket
}

fn dialed(decided: Decision<Connection>) -> Dial {
    match decided {
        Decision::Place(place) => place.dial,
        decided => panic!("no call was placed: {decided:?}"),
    }
}

fn connected() -> Connection {
    let mut socket = bound();
    connected_from(&mut socket);
    socket
}

fn connected_from(socket: &mut Connection) {
    decide(socket, connect(short(FAR, G4KLX)));
    assert_eq!(
        socket.connected(Asker::Waiting),
        ConnectOutcome::Reply(Reply::Done { result: 0, data: Vec::new() })
    );
}

fn listening(socket: &mut Connection, backlog: i32) {
    let listened = Decision::ReplyAndListen { reply: Reply::Done { result: 0, data: Vec::new() } };
    assert_eq!(decide(socket, listen(backlog)), listened);
}

fn caller() -> Caller {
    Caller {
        remote: station("3100765432", "G4KLX").into(),
        local: station("3100123456", "KZ2X-1").into(),
        via: path(&["KZ2X-1", "N0CALL-7"]),
        called_via: path(&["G4KLX", "N0CALL-7"]),
        through: NeighborLinked {
            neighbor: id("N0CALL-7"),
            link: Medium {
                port: "vhf".parse::<port::Name>().unwrap(),
                medium: Wire::Wire,
                bit_rate: 1200,
                largest_frame: 330,
            },
            local: id("KZ2X"),
        },
        lci: Lci::try_from(9).unwrap(),
        random_number: Some(0x01a5),
        user_data: UserData::default(),
    }
}

fn cause(cause: u8, diagnostic: u8) -> Vec<u8> {
    vec![cause, diagnostic]
}

fn cleared(cause: u8, diagnostic: u8) -> packet::NotConnected<Rose> {
    let cause = rose::wire::Cause { cause, diagnostic };
    packet::NotConnected::Failed(Failure::Protocol(Cleared {
        cause,
        local: false,
        failed_at: None,
    }))
}

fn requested_with(random_number: Option<u16>) -> rose::wire::Progress {
    let lci = Lci::try_from(1).unwrap();
    let requested = rose::wire::Requested { through: caller().through, lci, random_number };
    rose::wire::Progress::Requested(requested)
}

fn cleared_at_n0call_7() -> Cleared {
    Cleared {
        cause: rose::wire::Cause { cause: 0x0d, diagnostic: 0x43 },
        local: false,
        failed_at: Some(station("2043651002", "N0CALL-7")),
    }
}

fn facilities_of_the_call_to_far(random_number: [u8; 4], failed_at: [u8; 12]) -> Vec<u8> {
    [
        &ROSE0[..],
        &FAR,
        &KZ2X_1_WRITTEN,
        &G4KLX_WRITTEN,
        &[0, 1],
        &[0; 42],
        &N0CALL_7_WRITTEN,
        &[0; 35],
        &PADDING,
        &random_number,
        &failed_at,
    ]
    .concat()
}

fn own_name() -> Vec<u8> {
    [&ROSE_FAMILY[..], &ROSE0, &KZ2X_1_WRITTEN, &PADDING, &[0; 4], &[0; 44]].concat()
}

fn called_name() -> Vec<u8> {
    let count = 2u32.to_le_bytes();
    let digipeaters = [G4KLX_WRITTEN, N0CALL_7_WRITTEN].concat();
    [&ROSE_FAMILY[..], &ROSE0, &KZ2X_1_WRITTEN, &PADDING, &count, &digipeaters, &[0; 30]].concat()
}

fn callers_name() -> Vec<u8> {
    let count = 2u32.to_le_bytes();
    let digipeaters = [N0CALL_7_WRITTEN, KZ2X_1_WRITTEN].concat();
    [&ROSE_FAMILY[..], &FAR, &G4KLX_WRITTEN, &PADDING, &count, &digipeaters, &[0; 30]].concat()
}

fn far_name() -> Vec<u8> {
    let count = 1u32.to_le_bytes();
    [&ROSE_FAMILY[..], &FAR, &G4KLX_WRITTEN, &PADDING, &count, &N0CALL_7_WRITTEN, &[0; 37]].concat()
}

#[test]
fn a_rose_name_is_bound_at_packetd_as_its_station_with_no_identifiers() {
    let bound = Rose::bind(&name("3100123456", "KZ2X-1"));
    let station = station("3100123456", "KZ2X-1");
    assert_eq!(
        bound,
        Bind { name: rose::wire::Name::new(station), backlog: None, answer_time: None }
    );
    assert_eq!(name("3100123456", "KZ2X-1").to_string(), "KZ2X-1 at 3100123456");
}

#[test]
fn a_rose_name_of_an_address_alone_is_bound_at_packetd_with_no_callsign() {
    let bound = Rose::bind(&every_callsign_at("3100123456"));
    let name =
        rose::wire::Name::Station { address: rose("3100123456"), ax25: None, identifiers: None };
    assert_eq!(bound, Bind { name, backlog: None, answer_time: None });
    assert_eq!(every_callsign_at("3100123456").to_string(), "every callsign at 3100123456");
}

#[test]
fn a_call_no_socket_at_a_station_name_listens_for_falls_to_the_name_of_its_address_alone() {
    let fallen = Rose::fallback(&name("3100123456", "KZ2X-1"));
    assert_eq!(fallen, Some(every_callsign_at("3100123456")));
    assert_eq!(Rose::fallback(&every_callsign_at("3100123456")), None);
}

#[test]
fn bind_to_a_rose_interfaces_address_and_a_callsign_holds_them_as_a_rose_name() {
    let mut socket = Connection::new(CircuitKind::Packet);
    let octets = short(ROSE0, KZ2X_1);
    let decided = decide(&mut socket, bind(octets.clone()));
    assert_eq!(decided, Decision::Hold(hold(&octets, "KZ2X-1", State::Unconnected)));
    assert_eq!(
        Connection::name(&hold(&octets, "KZ2X-1", State::Unconnected)),
        name("3100123456", "KZ2X-1")
    );
    let unbound = [&ROSE_FAMILY[..], &[0; 62]].concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&unbound));
    assert_eq!(
        socket.bound(hold(&octets, "KZ2X-1", State::Unconnected)),
        Reply::Done { result: 0, data: Vec::new() }
    );
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&own_name()));
}

#[test]
fn bind_takes_the_callers_association_for_the_callsign() {
    let mut socket = Connection::new(CircuitKind::Packet);
    let decided =
        decide_as(&mut socket, bind(short(ROSE0, KZ2X_1)), Association::Address(id("N0CALL-7")));
    let associated = Hold {
        name: name("3100123456", "N0CALL-7"),
        sockaddr: read(&short(ROSE0, N0CALL_7)),
        state: State::Unconnected,
    };
    assert_eq!(decided, Decision::Hold(associated));
}

#[test]
fn bind_for_a_user_the_policy_refuses_is_eacces_once_the_interface_is_found() {
    let mut socket = Connection::new(CircuitKind::Packet);
    let decided = decide_as(&mut socket, bind(short(ROSE0, KZ2X_1)), Association::Refused);
    assert_eq!(decided, refused(Errno::ACCESS));
    let decided = decide_as(&mut socket, bind(short(FAR, KZ2X_1)), Association::Refused);
    assert_eq!(decided, refused(Errno::ADDRNOTAVAIL));
}

#[test]
fn bind_keeps_the_digipeaters_for_getsockname_and_holds_the_name_without_them() {
    let mut socket = Connection::new(CircuitKind::Packet);
    let octets = full(ROSE0, KZ2X_1, &[G4KLX, N0CALL_7]);
    let Decision::Hold(held) = decide(&mut socket, bind(octets.clone())) else {
        panic!("bind held no name");
    };
    assert_eq!(Connection::name(&held), name("3100123456", "KZ2X-1"));
    socket.bound(held);
    let expected = [
        &ROSE_FAMILY[..],
        &ROSE0,
        &KZ2X_1_WRITTEN,
        &PADDING,
        &2u32.to_le_bytes(),
        &G4KLX_WRITTEN,
        &N0CALL_7_WRITTEN,
        &[0; 30],
    ]
    .concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&expected));
}

#[test]
fn bind_with_the_null_callsign_holds_no_name() {
    let mut socket = Connection::new(CircuitKind::Packet);
    assert_eq!(decide(&mut socket, bind(short(ROSE0, NULL))), done(&[]));
    let expected = [&ROSE_FAMILY[..], &ROSE0, &NULL, &PADDING, &[0; 4], &[0; 44]].concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&expected));
}

#[test]
fn bind_to_an_address_no_rose_interface_has_is_eaddrnotavail() {
    assert_eq!(
        decide(&mut Connection::new(CircuitKind::Packet), bind(short(FAR, KZ2X_1))),
        refused(Errno::ADDRNOTAVAIL)
    );
}

#[test]
fn bind_refuses_a_sockaddr_that_does_not_read_with_einval() {
    let mut socket = Connection::new(CircuitKind::Packet);
    assert_eq!(
        decide(&mut socket, bind(short(ROSE0, KZ2X_1)[..27].to_vec())),
        refused(Errno::INVAL)
    );
    let mut ax25 = short(ROSE0, KZ2X_1);
    ax25[0] = 0x03;
    assert_eq!(decide(&mut socket, bind(ax25)), refused(Errno::INVAL));
}

#[test]
fn a_second_bind_is_einval() {
    let mut socket = bound();
    assert_eq!(decide(&mut socket, bind(short(ROSE0, KZ2X_1))), refused(Errno::INVAL));
    let mut null = Connection::new(CircuitKind::Packet);
    decide(&mut null, bind(short(ROSE0, NULL)));
    assert_eq!(decide(&mut null, bind(short(ROSE0, KZ2X_1))), refused(Errno::INVAL));
}

#[test]
fn connect_calls_the_address_and_callsign_by_the_digipeaters_with_the_options_set() {
    let mut socket = bound();
    for (option, value) in [(ROSE_T1, 30), (ROSE_T2, 60), (ROSE_T3, 90), (ROSE_IDLE, 2)] {
        assert_eq!(decide(&mut socket, setsockopt(option, value)), done(&[]));
    }
    assert_eq!(decide(&mut socket, setsockopt(ROSE_HOLDBACK, 9)), done(&[]));
    assert_eq!(decide(&mut socket, setsockopt(ROSE_DEFER, 1)), done(&[]));
    let options = vec![
        Setting::T1(Duration::from_secs(30)),
        Setting::T2(Duration::from_secs(60)),
        Setting::T3(Duration::from_secs(90)),
        Setting::Idle(Some(Duration::from_secs(120))),
        Setting::HoldBack(Duration::from_secs(9)),
    ];
    let decided = decide(&mut socket, connect(full(FAR, G4KLX, &[N0CALL_7])));
    let placed = place(name("3100123456", "KZ2X-1"), Some("G4KLX"), &["N0CALL-7"], options);
    assert_eq!(decided, Decision::Place(placed));
}

#[test]
fn connect_to_the_null_callsign_calls_the_address_alone() {
    let mut socket = bound();
    let decided = decide(&mut socket, connect(short(FAR, NULL)));
    let placed = place(name("3100123456", "KZ2X-1"), None, &[], Vec::new());
    assert_eq!(decided, Decision::Place(placed));
}

#[test]
fn a_call_placed_with_no_options_set_carries_no_options() {
    let mut socket = bound();
    let decided = decide(&mut socket, connect(short(FAR, G4KLX)));
    let placed = place(name("3100123456", "KZ2X-1"), Some("G4KLX"), &[], Vec::new());
    assert_eq!(decided, Decision::Place(placed));
}

#[test]
fn a_call_answered_with_no_options_set_carries_no_options() {
    let mut listener = bound();
    listening(&mut listener, 5);
    let Answer { settings, .. } = answered(&listener, &caller(), 0);
    assert_eq!(settings, Settings::default());
}

#[test]
fn connect_on_an_unbound_socket_binds_it_to_the_first_rose_interface_with_the_association() {
    let interfaces = configured(TWO_ROSE);
    let mut socket = Connection::new(CircuitKind::Packet);
    let association = Association::Address(id("N0CALL-7"));
    let decided = socket.decide(
        connect(short(FAR, G4KLX)),
        association,
        Privilege::Unprivileged,
        &interfaces,
    );
    let placed = place(name("3100999999", "N0CALL-7"), Some("G4KLX"), &[], Vec::new());
    assert_eq!(decided, Decision::Place(placed));
    let first = [0x31, 0x00, 0x99, 0x99, 0x99];
    let expected =
        [&ROSE_FAMILY[..], &first, &N0CALL_7_WRITTEN, &PADDING, &[0; 4], &[0; 44]].concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&expected));
    assert_eq!(decide(&mut socket, bind(short(ROSE0, KZ2X_1))), refused(Errno::INVAL));
}

#[test]
fn connect_on_an_unbound_socket_with_no_association_is_einval() {
    let mut socket = Connection::new(CircuitKind::Packet);
    assert_eq!(decide(&mut socket, connect(short(FAR, G4KLX))), refused(Errno::INVAL));
    let blocked = decide_as(&mut socket, connect(short(FAR, G4KLX)), Association::Refused);
    assert_eq!(blocked, refused(Errno::INVAL));
    let unbound = [&ROSE_FAMILY[..], &[0; 62]].concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&unbound));
}

#[test]
fn connect_on_an_unbound_socket_with_no_rose_interface_is_enetunreach() {
    let interfaces = configured(NO_ROSE);
    let mut socket = Connection::new(CircuitKind::Packet);
    let association = Association::Address(id("N0CALL-7"));
    let decided = socket.decide(
        connect(short(FAR, G4KLX)),
        association,
        Privilege::Unprivileged,
        &interfaces,
    );
    assert_eq!(decided, refused(Errno::NETUNREACH));
}

#[test]
fn connect_from_a_socket_bound_with_the_null_callsign_is_eaddrnotavail() {
    let mut socket = Connection::new(CircuitKind::Packet);
    decide(&mut socket, bind(short(ROSE0, NULL)));
    assert_eq!(decide(&mut socket, connect(short(FAR, G4KLX))), refused(Errno::ADDRNOTAVAIL));
}

#[test]
fn connect_through_more_digipeaters_than_six_with_the_sockets_own_is_einval() {
    let mut socket = bound_through(&[G4KLX; 4]);
    assert_eq!(
        decide(&mut socket, connect(full(FAR, G4KLX, &[N0CALL_7; 3]))),
        refused(Errno::INVAL)
    );
    let decided = decide(&mut socket, connect(full(FAR, G4KLX, &[N0CALL_7; 2])));
    let via = Digipeaters::called_side(path(&["N0CALL-7"; 2]))
        .with_calling_side(path(&["G4KLX"; 4]))
        .unwrap();
    assert_eq!(dialed(decided).via, via);
}

#[test]
fn connect_calls_by_the_digipeaters_bind_gave_and_those_of_the_address_called() {
    let mut socket = bound_through(&[N0CALL_7, KZ2X_1]);
    let decided = decide(&mut socket, connect(full(FAR, G4KLX, &[G4KLX, N0CALL_7])));
    let dial = Dial {
        destination: rose("3100765432"),
        called: Some(id("G4KLX")),
        via: Digipeaters::called_side(path(&["G4KLX", "N0CALL-7"]))
            .with_calling_side(path(&["N0CALL-7", "KZ2X-1"]))
            .unwrap(),
        options: Settings::default(),
        user_data: UserData::default(),
    };
    let placed = Place { from: Origin::Held(name("3100123456", "KZ2X-1")), dial };
    assert_eq!(decided, Decision::Place(placed));
}

#[test]
fn connect_from_a_socket_bound_through_the_null_callsign_is_einval() {
    let mut socket = bound_through(&[NULL]);
    assert_eq!(decide(&mut socket, connect(short(FAR, G4KLX))), refused(Errno::INVAL));
}

#[test]
fn connect_through_the_null_callsign_is_einval() {
    let mut socket = bound();
    assert_eq!(decide(&mut socket, connect(full(FAR, G4KLX, &[NULL]))), refused(Errno::INVAL));
}

#[test]
fn connect_refuses_an_address_that_does_not_read_with_einval() {
    let mut socket = bound();
    assert_eq!(
        decide(&mut socket, connect(short(FAR, G4KLX)[..20].to_vec())),
        refused(Errno::INVAL)
    );
}

#[test]
fn connect_while_connecting_is_ealready() {
    let mut socket = bound();
    decide(&mut socket, connect(short(FAR, G4KLX)));
    assert_eq!(decide(&mut socket, connect(short(FAR, G4KLX))), refused(Errno::ALREADY));
}

#[test]
fn connect_once_connected_or_listening_is_eisconn() {
    assert_eq!(decide(&mut connected(), connect(short(FAR, G4KLX))), refused(Errno::ISCONN));
    let mut socket = bound();
    listening(&mut socket, 5);
    assert_eq!(decide(&mut socket, connect(short(FAR, G4KLX))), refused(Errno::ISCONN));
    let mut unbound = Connection::new(CircuitKind::Packet);
    assert_eq!(decide(&mut unbound, listen(5)), done(&[]));
    assert_eq!(decide(&mut unbound, connect(short(FAR, G4KLX))), refused(Errno::ISCONN));
}

#[test]
fn a_blocking_connect_completes_with_its_reply_and_the_peer_is_the_address_called() {
    let mut socket = bound();
    assert_eq!(socket.reading(), Reading::Nothing);
    decide(&mut socket, connect(full(FAR, G4KLX, &[N0CALL_7])));
    assert_eq!(decide(&mut socket, Call::GetPeerName), refused(Errno::NOTCONN));
    assert_eq!(
        socket.connected(Asker::Waiting),
        ConnectOutcome::Reply(Reply::Done { result: 0, data: Vec::new() })
    );
    assert_eq!(socket.reading(), Reading::Packets);
    assert_eq!(decide(&mut socket, Call::GetPeerName), done(&far_name()));
}

#[test]
fn a_refused_call_leaves_its_cause_for_siocrsgcause_and_the_socket_bound() {
    let mut socket = bound();
    decide(&mut socket, connect(short(FAR, G4KLX)));
    let econnrefused = Reply::Failed { errno: Errno::CONNREFUSED.raw_os_error() };
    assert_eq!(
        socket.not_connected(&cleared(0x0d, 0x43), Asker::Waiting),
        ConnectOutcome::Reply(econnrefused)
    );
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGCAUSE, &[])), done(&cause(0x0d, 0x43)));
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&own_name()));
    let placed = place(name("3100123456", "KZ2X-1"), Some("G4KLX"), &[], Vec::new());
    assert_eq!(decide(&mut socket, connect(short(FAR, G4KLX))), Decision::Place(placed));
}

#[test]
fn a_call_that_fails_here_leaves_the_cause_as_it_was() {
    let mut socket = bound();
    decide(&mut socket, ioctl(SIOCRSSCAUSE, &[0x01, 0x02]));
    decide(&mut socket, connect(short(FAR, G4KLX)));
    let unreachable = packet::NotConnected::Failed(Failure::Local(Local::NoRoute));
    let enetunreach = Reply::Failed { errno: Errno::NETUNREACH.raw_os_error() };
    assert_eq!(
        socket.not_connected(&unreachable, Asker::Waiting),
        ConnectOutcome::Reply(enetunreach)
    );
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGCAUSE, &[])), done(&cause(0x01, 0x02)));
}

#[test]
fn a_call_whose_neighbor_is_out_of_order_is_enetunreach_and_leaves_the_cause_as_it_was() {
    let mut socket = bound();
    decide(&mut socket, ioctl(SIOCRSSCAUSE, &[0x01, 0x02]));
    decide(&mut socket, connect(short(FAR, G4KLX)));
    let out_of_order = packet::NotConnected::Failed(Failure::Protocol(Cleared {
        cause: rose::wire::Cause { cause: 0x09, diagnostic: 0 },
        local: true,
        failed_at: None,
    }));
    let enetunreach = Reply::Failed { errno: Errno::NETUNREACH.raw_os_error() };
    assert_eq!(
        socket.not_connected(&out_of_order, Asker::Waiting),
        ConnectOutcome::Reply(enetunreach)
    );
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGCAUSE, &[])), done(&cause(0x01, 0x02)));
}

#[test]
fn a_nonblocking_connect_asks_for_the_filler_and_a_refusal_is_so_error_then_econnrefused_once() {
    let mut socket = bound();
    let decided = decide(&mut socket, connect_nonblocking(short(FAR, G4KLX)));
    let placed = place(name("3100123456", "KZ2X-1"), Some("G4KLX"), &[], Vec::new());
    assert_eq!(decided, Decision::ReplyAndPlace { reply: Reply::Fill, place: placed.clone() });
    assert_eq!(decide(&mut socket, Call::Filled { count: 3 }), refused(Errno::INPROGRESS));
    assert_eq!(
        socket.not_connected(&cleared(0x05, 0x78), Asker::Waiting),
        ConnectOutcome::DiscardFiller { count: 3 }
    );
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ERROR), done(&111i32.to_le_bytes()));
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGCAUSE, &[])), done(&cause(0x05, 0x78)));
    assert_eq!(decide(&mut socket, connect(short(FAR, G4KLX))), refused(Errno::CONNREFUSED));
    assert_eq!(decide(&mut socket, connect(short(FAR, G4KLX))), Decision::Place(placed));
}

#[test]
fn siocrsgfacilities_is_einval_on_a_socket_with_no_call() {
    let get = || ioctl(SIOCRSGFACILITIES, &[]);
    assert_eq!(decide(&mut Connection::new(CircuitKind::Packet), get()), refused(Errno::INVAL));
    let mut socket = bound();
    assert_eq!(decide(&mut socket, get()), refused(Errno::INVAL));
    listening(&mut socket, 5);
    assert_eq!(decide(&mut socket, get()), refused(Errno::INVAL));
}

#[test]
fn siocrsgfacilities_gives_a_call_placed_with_this_end_as_the_source_and_the_far_end_as_the_dest() {
    let mut socket = bound();
    decide(&mut socket, connect_nonblocking(full(FAR, G4KLX, &[N0CALL_7])));
    let before = facilities_of_the_call_to_far([0; 4], [0; 12]);
    assert_eq!(before.len(), 128);
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGFACILITIES, &[])), done(&before));

    socket.progressed(&requested_with(Some(0x01a5)), at(0));
    let requested = facilities_of_the_call_to_far([0xa5, 0x01, 0, 0], [0; 12]);
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGFACILITIES, &[])), done(&requested));

    socket.connected(Asker::Gone);
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGFACILITIES, &[])), done(&requested));
}

#[test]
fn siocrsgfacilities_gives_a_call_placed_the_digipeaters_on_each_side() {
    let mut socket = bound_through(&[G4KLX, N0CALL_7]);
    decide(&mut socket, connect_nonblocking(full(FAR, G4KLX, &[KZ2X_1])));
    let expected = [
        &ROSE0[..],
        &FAR,
        &KZ2X_1_WRITTEN,
        &G4KLX_WRITTEN,
        &[2, 1],
        &G4KLX_WRITTEN,
        &N0CALL_7_WRITTEN,
        &[0; 28],
        &KZ2X_1_WRITTEN,
        &[0; 35],
        &PADDING,
        &[0; 4],
        &[0; 12],
    ]
    .concat();
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGFACILITIES, &[])), done(&expected));
}

#[test]
fn siocrsgfacilities_names_the_node_a_call_placed_failed_at_and_the_next_call_forgets_it() {
    let mut socket = bound();
    decide(&mut socket, connect(full(FAR, G4KLX, &[N0CALL_7])));
    socket.progressed(&requested_with(Some(0x01a5)), at(0));
    let refusal = packet::NotConnected::Failed(Failure::Protocol(cleared_at_n0call_7()));
    socket.not_connected(&refusal, Asker::Waiting);
    let failed_at = [0x20, 0x43, 0x65, 0x10, 0x02, 0x9c, 0x60, 0x86, 0x82, 0x98, 0x98, 0x6e];
    let expected = facilities_of_the_call_to_far([0xa5, 0x01, 0, 0], failed_at);
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGFACILITIES, &[])), done(&expected));

    decide(&mut socket, connect(full(FAR, G4KLX, &[N0CALL_7])));
    let next = facilities_of_the_call_to_far([0; 4], [0; 12]);
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGFACILITIES, &[])), done(&next));
}

#[test]
fn siocrsgfacilities_names_no_node_when_the_clear_names_none() {
    let mut socket = bound();
    decide(&mut socket, connect(full(FAR, G4KLX, &[N0CALL_7])));
    socket.not_connected(&cleared(0x0d, 0x43), Asker::Waiting);
    let expected = facilities_of_the_call_to_far([0; 4], [0; 12]);
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGFACILITIES, &[])), done(&expected));
}

fn facilities_of_the_caller(failed_at: [u8; 12]) -> Vec<u8> {
    [
        &ROSE0[..],
        &FAR,
        &KZ2X_1_WRITTEN,
        &G4KLX_WRITTEN,
        &[2, 2],
        &G4KLX_WRITTEN,
        &N0CALL_7_WRITTEN,
        &[0; 28],
        &N0CALL_7_WRITTEN,
        &KZ2X_1_WRITTEN,
        &[0; 28],
        &PADDING,
        &[0xa5, 0x01, 0, 0],
        &failed_at,
    ]
    .concat()
}

#[test]
fn siocrsgfacilities_gives_a_call_received_with_the_called_end_as_the_source_and_keeps_it_once_cleared()
 {
    let mut listener = bound();
    listening(&mut listener, 5);
    let Answer { mut socket, .. } = answered(&listener, &caller(), 0);
    let accepted = facilities_of_the_caller([0; 12]);
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGFACILITIES, &[])), done(&accepted));

    let cleared = packet::Closed::Ended(Failure::Protocol(cleared_at_n0call_7()));
    socket.ended(&cleared, at(100));
    let failed_at = [0x20, 0x43, 0x65, 0x10, 0x02, 0x9c, 0x60, 0x86, 0x82, 0x98, 0x98, 0x6e];
    let expected = facilities_of_the_caller(failed_at);
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGFACILITIES, &[])), done(&expected));
    assert_eq!(decide(&mut listener, ioctl(SIOCRSGFACILITIES, &[])), refused(Errno::INVAL));
}

#[test]
fn siocrsgfacilities_gives_a_call_held_ringing_under_rose_defer() {
    let mut listener = bound();
    decide(&mut listener, setsockopt(ROSE_DEFER, 1));
    listening(&mut listener, 5);
    let Answer { mut socket, .. } = answered(&listener, &caller(), 0);
    let expected = facilities_of_the_caller([0; 12]);
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGFACILITIES, &[])), done(&expected));
}

#[test]
fn listen_on_a_bound_socket_listens_at_its_name_and_a_second_is_eopnotsupp() {
    let mut socket = bound();
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ACCEPTCONN), done(&[0, 0, 0, 0]));
    listening(&mut socket, 5);
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ACCEPTCONN), done(&[1, 0, 0, 0]));
    assert_eq!(decide(&mut socket, listen(5)), refused(Errno::OPNOTSUPP));
}

#[test]
fn listen_on_a_socket_connecting_or_connected_is_einval() {
    let mut socket = bound();
    decide(&mut socket, connect(short(FAR, G4KLX)));
    assert_eq!(decide(&mut socket, listen(5)), refused(Errno::INVAL));
    assert_eq!(decide(&mut connected(), listen(5)), refused(Errno::INVAL));
}

#[test]
fn listen_on_a_socket_bound_with_the_null_callsign_holds_its_address_alone_and_listens() {
    let mut socket = Connection::new(CircuitKind::Packet);
    decide(&mut socket, bind(short(ROSE0, NULL)));
    let backlog = Backlog::new(5);
    let held = Hold {
        name: every_callsign_at("3100123456"),
        sockaddr: read(&short(ROSE0, NULL)),
        state: State::Listening { backlog },
    };
    assert_eq!(decide(&mut socket, listen(5)), Decision::HoldAndListen(held.clone()));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ACCEPTCONN), done(&[0, 0, 0, 0]));
    socket.bound(held);
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ACCEPTCONN), done(&[1, 0, 0, 0]));
    assert_eq!(decide(&mut socket, connect(short(FAR, G4KLX))), refused(Errno::ISCONN));
}

#[test]
fn listen_with_the_null_callsign_and_digipeaters_holds_its_address_alone_and_listens() {
    let mut socket = Connection::new(CircuitKind::Packet);
    let octets = full(ROSE0, NULL, &[G4KLX]);
    decide(&mut socket, bind(octets.clone()));
    let backlog = Backlog::new(5);
    let held = Hold {
        name: every_callsign_at("3100123456"),
        sockaddr: read(&octets),
        state: State::Listening { backlog },
    };
    assert_eq!(decide(&mut socket, listen(5)), Decision::HoldAndListen(held));
}

#[test]
fn a_call_to_a_null_callsign_listener_makes_a_socket_named_by_the_callsign_called() {
    let mut listener = Connection::new(CircuitKind::Packet);
    decide(&mut listener, bind(short(ROSE0, NULL)));
    let Decision::HoldAndListen(held) = decide(&mut listener, listen(5)) else {
        panic!("listen held no name");
    };
    listener.bound(held);
    let Answer { mut socket, caller, .. } = answered(&listener, &caller(), 0);
    assert_eq!(caller, callers_name());
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&called_name()));
    assert_eq!(decide(&mut socket, Call::GetPeerName), done(&callers_name()));
}

#[test]
fn listen_on_a_socket_bound_with_digipeaters_listens_and_hears_nothing() {
    let mut socket = Connection::new(CircuitKind::Packet);
    let Decision::Hold(held) = decide(&mut socket, bind(full(ROSE0, KZ2X_1, &[G4KLX]))) else {
        panic!("bind held no name");
    };
    socket.bound(held);
    assert_eq!(decide(&mut socket, listen(5)), done(&[]));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ACCEPTCONN), done(&[1, 0, 0, 0]));
}

#[test]
fn listen_on_an_unbound_socket_succeeds_and_bind_then_holds_the_name_and_listens() {
    let mut socket = Connection::new(CircuitKind::Packet);
    assert_eq!(decide(&mut socket, listen(3)), done(&[]));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ACCEPTCONN), done(&[1, 0, 0, 0]));
    assert_eq!(decide(&mut socket, listen(3)), refused(Errno::OPNOTSUPP));
    let octets = short(ROSE0, KZ2X_1);
    let backlog = Backlog::new(3);
    let decided = decide(&mut socket, bind(octets.clone()));
    let held = hold(&octets, "KZ2X-1", State::Listening { backlog });
    assert_eq!(decided, Decision::HoldAndListen(held.clone()));
    socket.bound(held);
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ACCEPTCONN), done(&[1, 0, 0, 0]));
    assert!(matches!(socket.decide_call(&caller(), 0, &interfaces()), CallDecision::Answer(_)));
}

#[test]
fn bind_after_listening_unbound_with_digipeaters_holds_the_name_and_hears_nothing() {
    let mut socket = Connection::new(CircuitKind::Packet);
    decide(&mut socket, listen(3));
    let octets = full(ROSE0, KZ2X_1, &[G4KLX]);
    let decided = decide(&mut socket, bind(octets.clone()));
    let backlog = Backlog::new(3);
    assert_eq!(decided, Decision::Hold(hold(&octets, "KZ2X-1", State::Listening { backlog })));
}

#[test]
fn bind_after_listening_unbound_with_the_null_callsign_holds_its_address_alone_and_listens() {
    let mut socket = Connection::new(CircuitKind::Packet);
    decide(&mut socket, listen(3));
    let octets = short(ROSE0, NULL);
    let backlog = Backlog::new(3);
    let held = Hold {
        name: every_callsign_at("3100123456"),
        sockaddr: read(&octets),
        state: State::Listening { backlog },
    };
    assert_eq!(decide(&mut socket, bind(octets)), Decision::HoldAndListen(held));
}

#[test]
fn a_call_is_answered_with_the_options_set_and_makes_a_socket_named_as_the_kernel_named_it() {
    let mut listener = bound();
    decide(&mut listener, setsockopt(ROSE_T1, 30));
    decide(&mut listener, setsockopt(ROSE_HOLDBACK, 9));
    decide(&mut listener, setsockopt(ROSE_QBITINCL, 1));
    decide(&mut listener, ioctl(SIOCRSSCAUSE, &[0x05, 0x01]));
    listening(&mut listener, 5);
    let Answer { settings, mut socket, caller } = answered(&listener, &caller(), 0);
    let options =
        vec![Setting::T1(Duration::from_secs(30)), Setting::HoldBack(Duration::from_secs(9))];
    assert_eq!(settings, Settings::new(options).unwrap());
    assert_eq!(caller, callers_name());
    assert_eq!(socket.ringing(), Ringing::No);
    assert_eq!(socket.reading(), Reading::Packets);
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&called_name()));
    assert_eq!(decide(&mut socket, Call::GetPeerName), done(&callers_name()));
    assert_eq!(int(&mut socket, SOL_ROSE_LEVEL, ROSE_T1), done(&[30, 0, 0, 0]));
    assert_eq!(int(&mut socket, SOL_ROSE_LEVEL, ROSE_HOLDBACK), done(&[9, 0, 0, 0]));
    assert_eq!(int(&mut socket, SOL_ROSE_LEVEL, ROSE_QBITINCL), done(&[1, 0, 0, 0]));
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGCAUSE, &[])), done(&cause(0, 0)));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ACCEPTCONN), done(&[0, 0, 0, 0]));
}

#[test]
fn a_call_is_refused_by_a_socket_not_listening_or_with_more_than_the_backlog_waiting() {
    assert_eq!(bound().decide_call(&caller(), 0, &interfaces()), CallDecision::Refuse);
    assert_eq!(connected().decide_call(&caller(), 0, &interfaces()), CallDecision::Refuse);
    let mut socket = bound();
    listening(&mut socket, 2);
    assert!(matches!(socket.decide_call(&caller(), 2, &interfaces()), CallDecision::Answer(_)));
    assert_eq!(socket.decide_call(&caller(), 3, &interfaces()), CallDecision::Refuse);
}

#[test]
fn with_rose_defer_the_socket_holds_the_call_ringing_until_siocrsaccept_answers_it() {
    let mut listener = bound();
    decide(&mut listener, setsockopt(ROSE_DEFER, 1));
    listening(&mut listener, 5);
    let Answer { mut socket, caller, .. } = answered(&listener, &caller(), 0);
    assert_eq!(caller, callers_name());
    assert_eq!(socket.ringing(), Ringing::Held);
    assert_eq!(socket.reading(), Reading::Nothing);
    assert_eq!(decide(&mut socket, Call::GetPeerName), done(&callers_name()));
    assert_eq!(int(&mut socket, SOL_ROSE_LEVEL, ROSE_DEFER), done(&[1, 0, 0, 0]));
    assert_eq!(decide(&mut socket, connect(short(FAR, G4KLX))), refused(Errno::ISCONN));
    assert_eq!(decide(&mut socket, listen(1)), refused(Errno::INVAL));
    assert_eq!(decide(&mut socket, setsockopt(ROSE_T2, 45)), done(&[]));
    assert_eq!(decide(&mut socket, ioctl(SIOCRSACCEPT, &[])), done(&[]));
    let options = vec![Setting::T2(Duration::from_secs(45))];
    let settings = Settings::new(options).unwrap();
    assert_eq!(socket.ringing(), Ringing::Answer(settings));
    assert_eq!(socket.reading(), Reading::Nothing);
    assert_eq!(socket.connected(Asker::Waiting), ConnectOutcome::Nothing);
    assert_eq!(socket.ringing(), Ringing::No);
    assert_eq!(socket.reading(), Reading::Packets);
    assert_eq!(decide(&mut socket, ioctl(SIOCRSACCEPT, &[])), done(&[]));
    assert_eq!(socket.ringing(), Ringing::No);
}

#[test]
fn siocrsaccept_on_a_socket_holding_no_ringing_call_does_nothing() {
    for mut socket in [Connection::new(CircuitKind::Packet), bound(), connected()] {
        assert_eq!(decide(&mut socket, ioctl(SIOCRSACCEPT, &[])), done(&[]));
        assert_eq!(socket.ringing(), Ringing::No);
    }
}

#[test]
fn the_cause_the_sockets_own_clear_carries_is_the_one_siocrsscause_set() {
    let mut socket = connected();
    assert_eq!(socket.clear(), Some(rose::wire::Cause { cause: 0, diagnostic: 0 }));
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGCAUSE, &[])), done(&cause(0, 0)));
    assert_eq!(decide(&mut socket, ioctl(SIOCRSSCAUSE, &[0x09, 0x30])), done(&[]));
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGCAUSE, &[])), done(&cause(0x09, 0x30)));
    assert_eq!(socket.clear(), Some(rose::wire::Cause { cause: 0x09, diagnostic: 0x30 }));
}

fn rose_node(call: &str) -> Identity {
    let node = Node {
        ax25: id(call),
        address: rose("3100123456"),
        coverage: Vec::new(),
        far_ends: Default::default(),
    };
    Identity { rose: Some(node), ..Identity::default() }
}

#[test]
fn siocrsgl2call_asks_packetd_for_the_stations_rose_callsign() {
    let mut socket = Connection::new(CircuitKind::Packet);
    let asked = decide(&mut socket, ioctl(SIOCRSGL2CALL, &[]));
    assert_eq!(asked, Decision::Ask(Ask::Identity(L2Call::Get)));
    let identity = rose_node("KZ2X-1");
    assert_eq!(
        socket.identity_info(L2Call::Get, &identity),
        Reply::Done { result: 0, data: KZ2X_1_WRITTEN.to_vec() }
    );
    let none = Identity { rose: None, ..identity };
    assert_eq!(
        socket.identity_info(L2Call::Get, &none),
        Reply::Done { result: 0, data: vec![0; 7] }
    );
}

#[test]
fn siocrssl2call_from_the_superuser_or_lsockemuds_user_asks_packetd_for_the_stations_rose_callsign()
{
    let mut socket = bound();
    let call = ioctl(SIOCRSSL2CALL, &KZ2X_1);
    let asked = socket.decide(call, Association::AnyAddress, Privilege::Privileged, &interfaces());
    assert_eq!(asked, Decision::Ask(Ask::Identity(L2Call::Set(id("KZ2X-1")))));
}

#[test]
fn siocrssl2call_succeeds_and_changes_nothing_when_it_names_the_callsign_packetd_gives_the_rose_node()
 {
    let socket = bound();
    let set = socket.identity_info(L2Call::Set(id("KZ2X-1")), &rose_node("KZ2X-1"));
    assert_eq!(set, Reply::Done { result: 0, data: Vec::new() });
}

#[test]
fn siocrssl2call_naming_another_callsign_than_packetds_or_with_no_rose_node_is_eperm() {
    let socket = bound();
    let failed = Reply::Failed { errno: Errno::PERM.raw_os_error() };
    assert_eq!(socket.identity_info(L2Call::Set(id("KZ2X-2")), &rose_node("KZ2X-1")), failed);
    let none = Identity { rose: None, ..rose_node("KZ2X-1") };
    assert_eq!(socket.identity_info(L2Call::Set(id("KZ2X-1")), &none), failed);
}

#[test]
fn siocrssl2call_from_another_user_or_naming_the_null_callsign_is_eperm() {
    let mut socket = bound();
    assert_eq!(decide(&mut socket, ioctl(SIOCRSSL2CALL, &KZ2X_1)), refused(Errno::PERM));
    let null = ioctl(SIOCRSSL2CALL, &NULL);
    let decided =
        socket.decide(null, Association::AnyAddress, Privilege::Privileged, &interfaces());
    assert_eq!(decided, refused(Errno::PERM));
}

#[test]
fn other_requests_are_einval() {
    let mut socket = bound();
    assert_eq!(decide(&mut socket, ioctl(SIOCAX25GETINFO, &[])), refused(Errno::INVAL));
    assert_eq!(decide(&mut socket, ioctl(SIOCRSSCAUSE, &[1])), refused(Errno::INVAL));
}

#[test]
fn each_option_reads_back_as_set() {
    let mut socket = Connection::new(CircuitKind::Packet);
    let cases = [
        (ROSE_DEFER, 7, 1),
        (ROSE_T1, 30, 30),
        (ROSE_T2, 60, 60),
        (ROSE_T3, 90, 90),
        (ROSE_IDLE, 4, 4),
        (ROSE_QBITINCL, 2, 1),
        (ROSE_HOLDBACK, 9, 9),
    ];
    for (option, value, read_back) in cases {
        assert_eq!(decide(&mut socket, setsockopt(option, value)), done(&[]), "{option}");
        let expected = done(&(read_back as u32).to_le_bytes());
        assert_eq!(int(&mut socket, SOL_ROSE_LEVEL, option), expected, "{option}");
    }
}

#[test]
fn a_timer_of_any_length_is_accepted_and_reads_back_as_set() {
    let mut socket = Connection::new(CircuitKind::Packet);
    for option in [ROSE_T1, ROSE_T2, ROSE_T3, ROSE_HOLDBACK, ROSE_IDLE] {
        for value in [3_601, 4_294_968, u32::MAX] {
            assert_eq!(decide(&mut socket, setsockopt(option, value)), done(&[]), "{option}");
            let expected = done(&value.to_le_bytes());
            assert_eq!(int(&mut socket, SOL_ROSE_LEVEL, option), expected, "{option}");
        }
    }
}

const TIMERS_AND_WHAT_PACKETD_IS_GIVEN: [(i32, u32, Setting); 9] = [
    (ROSE_T1, 3_599, Setting::T1(Duration::from_secs(3_599))),
    (ROSE_T1, 3_600, Setting::T1(Duration::from_secs(3_600))),
    (ROSE_T1, 3_601, Setting::T1(Duration::from_secs(3_600))),
    (ROSE_HOLDBACK, 3_599, Setting::HoldBack(Duration::from_secs(3_599))),
    (ROSE_HOLDBACK, 3_600, Setting::HoldBack(Duration::from_secs(3_600))),
    (ROSE_HOLDBACK, 3_601, Setting::HoldBack(Duration::from_secs(3_600))),
    (ROSE_IDLE, 1_439, Setting::Idle(Some(Duration::from_secs(86_340)))),
    (ROSE_IDLE, 1_440, Setting::Idle(Some(Duration::from_secs(86_400)))),
    (ROSE_IDLE, 1_441, Setting::Idle(Some(Duration::from_secs(86_400)))),
];

#[test]
fn a_call_is_placed_and_answered_with_a_timer_no_longer_than_packetd_allows() {
    for (option, value, setting) in TIMERS_AND_WHAT_PACKETD_IS_GIVEN {
        let given = Settings::new(vec![setting]).unwrap();
        let mut socket = bound();
        assert_eq!(decide(&mut socket, setsockopt(option, value)), done(&[]));
        let placed = dialed(decide(&mut socket, connect(short(FAR, G4KLX))));
        assert_eq!(placed.options, given, "{option} {value}");
        let mut listener = bound();
        assert_eq!(decide(&mut listener, setsockopt(option, value)), done(&[]));
        listening(&mut listener, 5);
        assert_eq!(answered(&listener, &caller(), 0).settings, given, "{option} {value}");
    }
}

#[test]
fn a_live_circuit_is_given_a_timer_no_longer_than_packetd_allows() {
    let mut socket = connected();
    for (option, value, setting) in TIMERS_AND_WHAT_PACKETD_IS_GIVEN {
        let reply = Reply::Done { result: 0, data: Vec::new() };
        let changed = Decision::ReplyAndChange { reply, setting };
        assert_eq!(decide(&mut socket, setsockopt(option, value)), changed, "{option} {value}");
        let expected = done(&value.to_le_bytes());
        assert_eq!(int(&mut socket, SOL_ROSE_LEVEL, option), expected, "{option} {value}");
    }
}

#[test]
fn an_option_never_set_reads_as_the_kernels_default() {
    let mut socket = Connection::new(CircuitKind::Packet);
    let cases = [
        (ROSE_DEFER, 0),
        (ROSE_T1, 200),
        (ROSE_T2, 180),
        (ROSE_T3, 180),
        (ROSE_IDLE, 0),
        (ROSE_QBITINCL, 0),
        (ROSE_HOLDBACK, 5),
    ];
    for (option, default) in cases {
        let expected = done(&(default as u32).to_le_bytes());
        assert_eq!(int(&mut socket, SOL_ROSE_LEVEL, option), expected, "{option}");
    }
}

#[test]
fn options_refuse_another_level_a_short_value_and_an_unknown_name_as_the_kernel_did() {
    let mut socket = Connection::new(CircuitKind::Packet);
    let ax25 = Call::SetSockOpt { level: SOL_AX25_LEVEL, name: ROSE_T1, value: vec![1, 0, 0, 0] };
    assert_eq!(decide(&mut socket, ax25), refused(Errno::NOPROTOOPT));
    let short = Call::SetSockOpt { level: SOL_ROSE_LEVEL, name: ROSE_T1, value: vec![1, 0, 0] };
    assert_eq!(decide(&mut socket, short), refused(Errno::INVAL));
    assert_eq!(decide(&mut socket, setsockopt(8, 1)), refused(Errno::NOPROTOOPT));
    assert_eq!(decide(&mut socket, setsockopt(ROSE_T1, 0)), refused(Errno::INVAL));
    assert_eq!(int(&mut socket, SOL_AX25_LEVEL, ROSE_T1), refused(Errno::NOPROTOOPT));
    assert_eq!(int(&mut socket, SOL_ROSE_LEVEL, 8), refused(Errno::NOPROTOOPT));
    let negative = getsockopt(SOL_ROSE_LEVEL, ROSE_T1, u32::MAX);
    assert_eq!(decide(&mut socket, negative), refused(Errno::INVAL));
    assert_eq!(decide(&mut socket, getsockopt(SOL_ROSE_LEVEL, ROSE_T1, 2)), done(&[200, 0]));
    assert_eq!(decide(&mut socket, getsockopt(SOL_ROSE_LEVEL, ROSE_T1, 16)), done(&[200, 0, 0, 0]));
}

#[test]
fn a_circuit_option_set_on_a_connected_socket_changes_the_circuit() {
    let mut socket = connected();
    let reply = Reply::Done { result: 0, data: Vec::new() };
    let changed = Decision::ReplyAndChange { reply, setting: Setting::T3(Duration::from_secs(90)) };
    assert_eq!(decide(&mut socket, setsockopt(ROSE_T3, 90)), changed);
    let idle = Decision::ReplyAndChange {
        reply: Reply::Done { result: 0, data: Vec::new() },
        setting: Setting::Idle(None),
    };
    assert_eq!(decide(&mut socket, setsockopt(ROSE_IDLE, 0)), idle);
    let holdback = Decision::ReplyAndChange {
        reply: Reply::Done { result: 0, data: Vec::new() },
        setting: Setting::HoldBack(Duration::from_secs(3)),
    };
    assert_eq!(decide(&mut socket, setsockopt(ROSE_HOLDBACK, 3)), holdback);
    assert_eq!(decide(&mut socket, setsockopt(ROSE_QBITINCL, 1)), done(&[]));
    assert_eq!(decide(&mut bound(), setsockopt(ROSE_T3, 90)), done(&[]));
}

#[test]
fn the_socket_level_options_forwarded_are_a_rose_sequenced_packet_sockets() {
    let mut socket = Connection::new(CircuitKind::Packet);
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_TYPE), done(&5i32.to_le_bytes()));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_DOMAIN), done(&11i32.to_le_bytes()));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_PROTOCOL), done(&[0, 0, 0, 0]));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ERROR), done(&[0, 0, 0, 0]));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_RCVBUF), refused(Errno::NOPROTOOPT));
}

#[test]
fn without_rose_qbitincl_packets_pass_as_they_are_and_qualified_data_reads_as_data() {
    let socket = connected();
    let packet = Bytes::from_static(b"\x01hello");
    assert_eq!(socket.written(packet.clone()), Written::Send(packet.clone()));
    assert_eq!(socket.received(packet.clone()), packet);
    assert_eq!(socket.qualified(Bytes::from_static(b"q")), Bytes::from_static(b"q"));
}

#[test]
fn with_rose_qbitincl_the_first_octet_says_whether_a_packet_is_qualified_data() {
    let mut socket = connected();
    decide(&mut socket, setsockopt(ROSE_QBITINCL, 1));
    assert_eq!(
        socket.written(Bytes::from_static(b"\x00hello")),
        Written::Send(Bytes::from_static(b"hello"))
    );
    assert_eq!(
        socket.written(Bytes::from_static(b"\x01q")),
        Written::Qualified(Bytes::from_static(b"q"))
    );
    assert_eq!(
        socket.written(Bytes::from_static(b"\x80q")),
        Written::Qualified(Bytes::from_static(b"q"))
    );
    assert_eq!(socket.written(Bytes::from_static(b"\x00")), Written::Send(Bytes::new()));
    assert_eq!(socket.written(Bytes::new()), Written::Dropped);
    assert_eq!(socket.received(Bytes::from_static(b"hello")), Bytes::from_static(b"\x00hello"));
    assert_eq!(socket.qualified(Bytes::from_static(b"q")), Bytes::from_static(b"\x01q"));
}

#[test]
fn shutdown_and_sendto_are_eopnotsupp() {
    let mut socket = connected();
    assert_eq!(decide(&mut socket, Call::Shutdown { how: 2 }), refused(Errno::OPNOTSUPP));
    let sendto = Call::SendTo { flags: 0, address: short(FAR, G4KLX), payload: b"hi".to_vec() };
    assert_eq!(decide(&mut socket, sendto), refused(Errno::OPNOTSUPP));
}

#[test]
fn getpeername_is_enotconn_until_a_call_connects() {
    assert_eq!(
        decide(&mut Connection::new(CircuitKind::Packet), Call::GetPeerName),
        refused(Errno::NOTCONN)
    );
    assert_eq!(decide(&mut bound(), Call::GetPeerName), refused(Errno::NOTCONN));
}

#[test]
fn a_failed_call_is_the_errno_linux_rose_gives() {
    let unreachable = packet::NotConnected::Failed(Failure::Local(Local::NoRoute));
    assert_eq!(Connection::connect_failed(&unreachable), Errno::NETUNREACH);
    assert_eq!(Connection::connect_failed(&cleared(0, 0)), Errno::CONNREFUSED);
}

fn line_of(socket: &Connection, status: Option<&CircuitStatus<Rose>>) -> Option<String> {
    let numbers = NeighborNumbers::default();
    let reported = status.map_or(Reported::Nothing, Reported::Status);
    socket.line(Cookie::new(0x2a), Inode::new(4711), reported, &interfaces(), &numbers, at(0))
}

fn circuit_status() -> CircuitStatus<Rose> {
    let established = rose::wire::Established {
        remote: station("3100765432", "G4KLX").into(),
        local: station("3100123456", "KZ2X-1").into(),
        lci: 0x0123,
        largest_packet: 128,
        through: caller().through,
    };
    CircuitStatus {
        number: 3,
        circuit: None,
        inbound: false,
        attached: true,
        state: CircuitState::Connected,
        since: Default::default(),
        established,
        figures: Figures {
            unsent: 100,
            sequence: SequenceNumbers { send: 5, receive: 3, acknowledged: 2 },
            ..Figures::default()
        },
        call: None,
        ended: None,
        effective_packet_size: None,
    }
}

#[test]
fn a_rose_socket_not_bound_has_no_line_even_listening() {
    let mut listening_unbound = Connection::new(CircuitKind::Packet);
    assert_eq!(decide(&mut listening_unbound, listen(5)), done(&[]));
    for socket in [Connection::new(CircuitKind::Packet), listening_unbound] {
        assert_eq!(line_of(&socket, None), None);
    }
}

#[test]
fn a_bound_rose_socket_has_its_address_callsign_and_interface_with_no_destination_in_state_0() {
    let expected = "*          *         3100123456 KZ2X-1    rose0 000 00000  0  0  0  0   0 200 180 180   5   0/000     0     0 4711\n";
    assert_eq!(line_of(&bound(), None).as_deref(), Some(expected));
    let mut listener = bound();
    listening(&mut listener, 5);
    assert_eq!(line_of(&listener, None).as_deref(), Some(expected));
}

#[test]
fn a_rose_socket_bound_with_the_null_callsign_shows_its_callsign_as_unknown() {
    let mut socket = Connection::new(CircuitKind::Packet);
    assert_eq!(decide(&mut socket, bind(short(ROSE0, NULL))), done(&[]));
    let expected = "*          *         3100123456 ??????-?  rose0 000 00000  0  0  0  0   0 200 180 180   5   0/000     0     0 4711\n";
    assert_eq!(line_of(&socket, None).as_deref(), Some(expected));
}

#[test]
fn a_rose_socket_placing_a_call_has_the_address_and_callsign_called_and_its_options_in_state_1() {
    let mut socket = bound();
    for (name, value) in [(ROSE_T1, 30), (ROSE_T2, 60), (ROSE_T3, 90), (ROSE_IDLE, 10)] {
        assert_eq!(decide(&mut socket, setsockopt(name, value)), done(&[]));
    }
    assert_eq!(decide(&mut socket, setsockopt(ROSE_HOLDBACK, 9)), done(&[]));
    decide(&mut socket, connect_nonblocking(full(FAR, G4KLX, &[N0CALL_7])));
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 000 00000  1  0  0  0   0  30  60  90   9   0/010     0     0 4711\n";
    assert_eq!(line_of(&socket, None).as_deref(), Some(expected));
}

fn routed_through_n0call_7() -> NeighborNumbers {
    let route = |neighbor| rose::wire::Route {
        prefix: rose("3100765432"),
        digits: Bounded::new(10).unwrap(),
        neighbor: id(neighbor),
        port: "vhf".parse::<port::Name>().unwrap(),
    };
    RoseRouting::default().numbers(&[route("KZ2Y"), route("N0CALL-7")])
}

fn line_at(socket: &Connection, reported: Reported<'_, Rose>, seconds: u64) -> Option<String> {
    let (cookie, inode, numbers) = (Cookie::new(0x2a), Inode::new(4711), routed_through_n0call_7());
    socket.line(cookie, inode, reported, &interfaces(), &numbers, at(seconds * SECOND))
}

const SECOND: u64 = 1_000_000_000;

#[test]
fn a_rose_socket_placing_a_call_has_the_neighbor_and_channel_of_the_last_request_and_its_t1_running()
 {
    let mut socket = bound();
    assert_eq!(decide(&mut socket, setsockopt(ROSE_T1, 30)), done(&[]));
    decide(&mut socket, connect_nonblocking(full(FAR, G4KLX, &[N0CALL_7])));
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 000 00000  1  0  0  0   0  30 180 180   5   0/000     0     0 4711\n";
    assert_eq!(line_at(&socket, Reported::Nothing, 100).as_deref(), Some(expected));

    let requested = |neighbor, lci| {
        let through = NeighborLinked { neighbor: id(neighbor), ..caller().through };
        let lci = Lci::try_from(lci).unwrap();
        rose::wire::Progress::Requested(rose::wire::Requested { through, lci, random_number: None })
    };
    socket.progressed(&requested("KZ2Y", 1), at(100 * SECOND));
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 001 00001  1  0  0  0  20  30 180 180   5   0/000     0     0 4711\n";
    assert_eq!(line_at(&socket, Reported::Nothing, 110).as_deref(), Some(expected));

    socket.progressed(&requested("N0CALL-7", 0x1a), at(112 * SECOND));
    socket.progressed(&rose::wire::Progress::Linked(caller().through), at(113 * SECOND));
    assert_eq!(decide(&mut socket, setsockopt(ROSE_T1, 90)), done(&[]));
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 01A 00002  1  0  0  0  28  90 180 180   5   0/000     0     0 4711\n";
    assert_eq!(line_at(&socket, Reported::Nothing, 114).as_deref(), Some(expected));
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 01A 00002  1  0  0  0   0  90 180 180   5   0/000     0     0 4711\n";
    assert_eq!(line_at(&socket, Reported::Nothing, 200).as_deref(), Some(expected));

    socket.closed();
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    ???   01A 00002  2  0  0  0   0  90 180 180   5   0/000     0     0 4711\n";
    assert_eq!(line_at(&socket, Reported::Nothing, 114).as_deref(), Some(expected));
}

#[test]
fn a_rose_socket_whose_call_failed_has_no_neighbor_channel_or_timer() {
    let mut socket = bound();
    decide(&mut socket, connect_nonblocking(full(FAR, G4KLX, &[N0CALL_7])));
    socket.progressed(&requested_with(None), at(0));
    socket.not_connected(&cleared(0x09, 0), Asker::Gone);
    let expected = "*          *         3100123456 KZ2X-1    rose0 000 00000  0  0  0  0   0 200 180 180   5   0/000     0     0 4711\n";
    assert_eq!(line_at(&socket, Reported::Nothing, 1).as_deref(), Some(expected));
}

#[test]
fn a_rose_socket_holding_a_call_ringing_has_the_neighbor_and_channel_it_came_on() {
    let mut listener = bound();
    decide(&mut listener, setsockopt(ROSE_DEFER, 1));
    listening(&mut listener, 5);
    let Answer { socket, .. } = answered(&listener, &caller(), 0);
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 009 00002  5  0  0  0   0 200 180 180   5   0/000     0     0 4711\n";
    assert_eq!(line_at(&socket, Reported::Caller(&caller()), 1).as_deref(), Some(expected));
}

#[test]
fn a_connected_rose_socket_has_its_circuits_lci_and_unsent_from_its_status_or_else_0() {
    let socket = connected();
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 123 00000  3  5  3  2   0 200 180 180   5   0/000   100     0 4711\n";
    assert_eq!(line_of(&socket, Some(&circuit_status())).as_deref(), Some(expected));
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 000 00000  3  0  0  0   0 200 180 180   5   0/000     0     0 4711\n";
    assert_eq!(line_of(&socket, None).as_deref(), Some(expected));
}

fn with_call(
    state: rose::wire::CallState,
    timer_left: Option<Duration>,
    idle_left: Option<Duration>,
) -> CircuitStatus<Rose> {
    let call = Some(rose::wire::CallStatus { state, timer_left, idle_left });
    CircuitStatus { call, ..circuit_status() }
}

#[test]
fn a_connected_rose_socket_has_its_calls_state_the_seconds_left_of_its_timer_and_the_minutes_left_of_its_idle_time()
 {
    let mut socket = bound();
    assert_eq!(decide(&mut socket, setsockopt(ROSE_IDLE, 10)), done(&[]));
    connected_from(&mut socket);
    let held_back = with_call(
        rose::wire::CallState::DataTransfer,
        Some(Duration::from_millis(4_900)),
        Some(Duration::from_secs(599)),
    );
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 123 00000  3  5  3  2   4 200 180 180   5   9/010   100     0 4711\n";
    assert_eq!(line_of(&socket, Some(&held_back)).as_deref(), Some(expected));

    let resetting = with_call(
        rose::wire::CallState::AwaitingResetConfirmation,
        Some(Duration::from_secs(179)),
        None,
    );
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 123 00000  4  5  3  2 179 200 180 180   5   0/010   100     0 4711\n";
    assert_eq!(line_of(&socket, Some(&resetting)).as_deref(), Some(expected));

    let clearing = with_call(
        rose::wire::CallState::AwaitingClearConfirmation,
        Some(Duration::from_secs(90)),
        None,
    );
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 123 00000  2  5  3  2  90 200 180 180   5   0/010   100     0 4711\n";
    assert_eq!(line_of(&socket, Some(&clearing)).as_deref(), Some(expected));
}

#[test]
fn a_closed_rose_socket_is_in_state_2_with_the_time_left_of_t3_once_packetd_sends_the_clear() {
    let mut socket = connected();
    socket.closed();
    let sending = with_call(
        rose::wire::CallState::DataTransfer,
        Some(Duration::from_secs(4)),
        Some(Duration::from_secs(600)),
    );
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    ???   123 00000  2  5  3  2   0 200 180 180   5   0/000   100     0 4711\n";
    assert_eq!(line_of(&socket, Some(&sending)).as_deref(), Some(expected));

    let clearing = with_call(
        rose::wire::CallState::AwaitingClearConfirmation,
        Some(Duration::from_secs(179)),
        None,
    );
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    ???   123 00000  2  5  3  2 179 200 180 180   5   0/000   100     0 4711\n";
    assert_eq!(line_of(&socket, Some(&clearing)).as_deref(), Some(expected));
}

#[test]
fn a_rose_socket_made_for_a_call_has_the_caller_and_the_listeners_options_and_ringing_is_state_5() {
    let mut listener = bound();
    assert_eq!(decide(&mut listener, setsockopt(ROSE_T1, 45)), done(&[]));
    listening(&mut listener, 5);
    let Answer { socket, .. } = answered(&listener, &caller(), 0);
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 000 00000  3  0  0  0   0  45 180 180   5   0/000     0     0 4711\n";
    assert_eq!(line_of(&socket, None).as_deref(), Some(expected));
    decide(&mut listener, setsockopt(ROSE_DEFER, 1));
    let Answer { socket, .. } = answered(&listener, &caller(), 0);
    let expected = "3100765432 G4KLX-0   3100123456 KZ2X-1    rose0 000 00000  5  0  0  0   0  45 180 180   5   0/000     0     0 4711\n";
    assert_eq!(line_of(&socket, None).as_deref(), Some(expected));
}

const SIOCADDRT: u64 = 0x890b;
const SIOCDELRT: u64 = 0x890c;

fn rose_route(address: [u8; 5], digits: u16, device: &[u8], digipeaters: &[[u8; 7]]) -> Vec<u8> {
    let mut named = [0; 16];
    named[..device.len()].copy_from_slice(device);
    let count = digipeaters.len() as u8;
    let mut octets = [&address[..], &[0], &digits.to_le_bytes(), &G4KLX, &named, &[count]].concat();
    octets.extend(digipeaters.iter().flatten());
    octets.resize(88, 0);
    octets
}

fn as_superuser(call: Call) -> Decision<Connection> {
    bound().decide(call, Association::AnyAddress, Privilege::Privileged, &interfaces())
}

fn route_to_far(digits: u32) -> rose::wire::Route {
    rose::wire::Route {
        prefix: rose("3100765432"),
        digits: urf::packet::wire::Bounded::new(digits).unwrap(),
        neighbor: id("G4KLX"),
        port: "vhf".parse::<port::Name>().unwrap(),
    }
}

#[test]
fn siocaddrt_asks_packetd_for_the_route_through_the_neighbor_by_its_digipeaters_on_the_device() {
    let added = ioctl(SIOCADDRT, &rose_route(FAR, 6, b"ax0", &[N0CALL_7]));
    let change = Change::AddRose {
        route: route_to_far(6),
        via: urf::ax25::wire::Path::new(vec![id("N0CALL-7")]).unwrap(),
    };
    assert_eq!(as_superuser(added), Decision::Ask(Ask::Route(change)));
}

#[test]
fn siocdelrt_asks_packetd_to_remove_the_route_and_siocrsclrrt_every_route() {
    let deleted = ioctl(SIOCDELRT, &rose_route(FAR, 10, b"ax0", &[]));
    assert_eq!(
        as_superuser(deleted),
        Decision::Ask(Ask::Route(Change::RemoveRose(route_to_far(10))))
    );
    assert_eq!(as_superuser(ioctl(SIOCRSCLRRT, &[])), Decision::Ask(Ask::Route(Change::ClearRose)));
}

#[test]
fn a_route_to_a_rose_interfaces_own_address_or_on_a_device_no_ax25_interface_is_einval() {
    let ourselves = ioctl(SIOCADDRT, &rose_route(ROSE0, 10, b"ax0", &[]));
    assert_eq!(as_superuser(ourselves), refused(Errno::INVAL));
    for device in [&b"rose0"[..], b"nr0", b"ax9"] {
        for request in [SIOCADDRT, SIOCDELRT] {
            let asked = ioctl(request, &rose_route(FAR, 10, device, &[]));
            assert_eq!(as_superuser(asked), refused(Errno::INVAL), "{device:?} {request:#x}");
        }
    }
}

#[test]
fn the_routing_ioctls_from_a_user_other_than_the_superuser_and_lsockemuds_are_eperm() {
    for request in [SIOCADDRT, SIOCDELRT, SIOCRSCLRRT] {
        for argument in [rose_route(FAR, 10, b"ax0", &[]), Vec::new()] {
            let decided = decide(&mut bound(), ioctl(request, &argument));
            assert_eq!(decided, refused(Errno::PERM), "{request:#x}");
        }
    }
}

#[test]
fn a_route_whose_device_name_and_unused_digipeaters_are_followed_by_garbage_is_added() {
    let mut given = rose_route(FAR, 6, b"ax0", &[]);
    given[19..31].fill(0xa5);
    given[32..].fill(0x5a);
    let none = urf::ax25::wire::Path::new(Vec::new()).unwrap();
    let change = Change::AddRose { route: route_to_far(6), via: none };
    assert_eq!(as_superuser(ioctl(SIOCADDRT, &given)), Decision::Ask(Ask::Route(change)));
}

#[test]
fn a_circuit_the_far_end_clears_leaves_its_cause_and_a_socket_in_state_0_with_no_peer() {
    let mut socket = connected();
    let cause = rose::wire::Cause { cause: 0x01, diagnostic: 0x30 };
    let cleared = Cleared { cause, local: false, failed_at: None };
    socket.ended(&packet::Closed::Ended(Failure::Protocol(cleared)), at(100));
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGCAUSE, &[])), done(&[0x01, 0x30]));
    assert_eq!(decide(&mut socket, Call::GetPeerName), refused(Errno::NOTCONN));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ERROR), done(&[0, 0, 0, 0]));
    assert_eq!(decide(&mut socket, connect(short(FAR, G4KLX))), refused(Errno::NOTCONN));
    assert_eq!(decide(&mut socket, listen(5)), refused(Errno::INVAL));
    assert_eq!(socket.reading(), Reading::Nothing);
    let expected = "*          *         3100123456 KZ2X-1    rose0 000 00000  0  0  0  0   0 200 180 180   5   0/000     0     0 4711\n";
    assert_eq!(line_of(&socket, None).as_deref(), Some(expected));
}

#[test]
fn a_circuit_packetd_ends_without_a_clear_is_so_error_once_and_leaves_the_cause() {
    let mut socket = connected();
    decide(&mut socket, ioctl(SIOCRSSCAUSE, &[0x09, 0x00]));
    socket.ended(&packet::Closed::Ended(Failure::Local(Local::Unanswered)), at(100));
    let timed_out = libc::ETIMEDOUT.to_ne_bytes();
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ERROR), done(&timed_out));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ERROR), done(&[0, 0, 0, 0]));
    assert_eq!(decide(&mut socket, ioctl(SIOCRSGCAUSE, &[])), done(&[0x09, 0x00]));
}

#[test]
fn a_circuit_that_ends_for_want_of_traffic_leaves_no_error_as_the_kernels_idle_timer_did() {
    let mut socket = connected();
    socket.ended(&packet::Closed::Ended(Failure::Local(Local::Idle)), at(100));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ERROR), done(&[0, 0, 0, 0]));
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::NOTCONN));
}

#[test]
fn a_circuit_lost_with_packetd_is_so_error_enetdown_once() {
    let mut socket = connected();
    socket.ended(&packet::Closed::Gone(packet::Gone::Ended), at(100));
    let down = libc::ENETDOWN.to_ne_bytes();
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ERROR), done(&down));
    assert_eq!(decide(&mut socket, Call::GetPeerName), refused(Errno::NOTCONN));
}

fn at(nanoseconds: u64) -> Monotonic {
    Monotonic { nanoseconds }
}

fn failed_with(errno: Errno) -> Reply {
    Reply::Failed { errno: errno.raw_os_error() }
}

fn cleared_by_the_far_end() -> packet::Closed<Rose> {
    let cleared = Cleared {
        cause: rose::wire::Cause { cause: 0, diagnostic: 0 },
        local: false,
        failed_at: None,
    };
    packet::Closed::Ended(Failure::Protocol(cleared))
}

#[test]
fn an_empty_read_on_a_connected_socket_or_one_holding_a_call_ringing_is_nothing_wrong() {
    let nothing_wrong = Reply::Done { result: 0, data: Vec::new() };
    assert_eq!(connected().empty_read(at(50)), nothing_wrong);
    let mut listener = bound();
    decide(&mut listener, setsockopt(ROSE_DEFER, 1));
    listening(&mut listener, 5);
    assert_eq!(answered(&listener, &caller(), 0).socket.empty_read(at(50)), nothing_wrong);
}

#[test]
fn after_the_far_end_clears_an_empty_read_is_enotconn_whenever_it_began() {
    let mut socket = connected();
    socket.ended(&cleared_by_the_far_end(), at(100));
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::NOTCONN));
    assert_eq!(socket.empty_read(at(150)), failed_with(Errno::NOTCONN));
}

#[test]
fn a_read_waiting_when_the_circuit_went_unanswered_is_etimedout_once_and_then_enotconn() {
    let mut socket = connected();
    socket.ended(&packet::Closed::Ended(Failure::Local(Local::Unanswered)), at(100));
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::TIMEDOUT));
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::NOTCONN));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ERROR), done(&[0, 0, 0, 0]));
}

#[test]
fn a_read_begun_after_the_circuit_went_unanswered_is_enotconn_and_so_error_is_etimedout_once() {
    let mut socket = connected();
    socket.ended(&packet::Closed::Ended(Failure::Local(Local::Unanswered)), at(100));
    assert_eq!(socket.empty_read(at(150)), failed_with(Errno::NOTCONN));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ERROR), done(&libc::ETIMEDOUT.to_ne_bytes()));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ERROR), done(&[0, 0, 0, 0]));
}

#[test]
fn a_rose_stream_socket_places_and_answers_calls_with_a_stream_circuit() {
    let mut socket = Connection::new(CircuitKind::Stream);
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_TYPE), done(&[1, 0, 0, 0]));
    let Decision::Hold(held) = decide(&mut socket, bind(short(ROSE0, KZ2X_1))) else {
        panic!("bind held no name");
    };
    socket.bound(held);
    let placed =
        place(name("3100123456", "KZ2X-1"), Some("G4KLX"), &[], vec![Setting::Stream(true)]);
    let connected = decide(&mut socket.clone(), connect(short(FAR, G4KLX)));
    assert_eq!(connected, Decision::Place(placed));
    listening(&mut socket, 5);
    let Answer { settings, mut socket, .. } = answered(&socket, &caller(), 0);
    assert_eq!(settings, Settings::new(vec![Setting::Stream(true)]).unwrap());
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_TYPE), done(&[1, 0, 0, 0]));
}

#[test]
fn rose_qbitincl_is_enoprotoopt_on_a_stream_socket() {
    let mut socket = Connection::new(CircuitKind::Stream);
    for value in [0, 1] {
        let set = decide(&mut socket, setsockopt(ROSE_QBITINCL, value));
        assert_eq!(set, refused(Errno::NOPROTOOPT), "{value}");
    }
    assert_eq!(int(&mut socket, SOL_ROSE_LEVEL, ROSE_QBITINCL), refused(Errno::NOPROTOOPT));
    assert_eq!(decide(&mut socket, setsockopt(ROSE_IDLE, 1)), done(&[]));
}
