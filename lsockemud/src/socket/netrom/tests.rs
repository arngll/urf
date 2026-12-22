// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use rax25_wire::{Call, Monotonic, Reply};
use rustix::io::Errno;
use urf::packet;
use urf::types::netrom::Alias;
use urf::types::netrom::routing::Quality;
use urf::types::port;
use urf::types::station::testing::id;
use urf::wire::ax25::NeighborLinked;
use urf::wire::calls::{Bind, Cause, CircuitStatus, Figures, SequenceNumbers};
use urf::wire::link::{Link as Medium, Medium as Wire};
use urf::wire::netrom::{
    self as wire, Address, Advertisement, Called, Caller, Dial, Ended, Setting,
};
use urf::wire::{Bounded, Local, Settings, State as CircuitState};

use super::*;
use crate::config::Config;
use crate::linux::proc::NeighborNumbers;
use crate::names::Protocol as _;
use crate::pair::{Cookie, Inode};
use crate::routes::Change;
use crate::socket::Ask;
use crate::socket::Seqpacket as _;
use crate::testing::{interfaces, sockaddr_netrom as full};

const KZ2X_1: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x02];
const KZ2X_2: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x04];
const KZ2X_2_WRITTEN: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x64];
const KZ2X_3: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x06];
const KZ2X_3_WRITTEN: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x66];
const G4KLX: [u8; 7] = [0x8e, 0x68, 0x96, 0x98, 0xb0, 0x40, 0x00];
const G4KLX_WRITTEN: [u8; 7] = [0x8e, 0x68, 0x96, 0x98, 0xb0, 0x40, 0x60];
const N0CALL_7: [u8; 7] = [0x9c, 0x60, 0x86, 0x82, 0x98, 0x98, 0x0e];
const N0CALL_7_WRITTEN: [u8; 7] = [0x9c, 0x60, 0x86, 0x82, 0x98, 0x98, 0x6e];
const NOT_A_CALL: [u8; 7] = [0; 7];

const NETROM_FAMILY: [u8; 2] = [0x06, 0x00];
const PADDING: [u8; 3] = [0, 0, 0];
const NO_DIGIS: [u8; 4] = [0, 0, 0, 0];
const ONE_DIGI: [u8; 4] = [1, 0, 0, 0];

const SOL_SOCKET: i32 = 1;
const SOL_AX25_LEVEL: i32 = 257;
const SOL_NETROM_LEVEL: i32 = 259;
const NETROM_T1: i32 = 1;
const NETROM_T2: i32 = 2;
const NETROM_N2: i32 = 3;
const NETROM_T4: i32 = 6;
const NETROM_IDLE: i32 = 7;
const SO_TYPE: i32 = 3;
const SO_ERROR: i32 = 4;
const SO_RCVBUF: i32 = 8;
const SO_ACCEPTCONN: i32 = 30;
const SO_PROTOCOL: i32 = 38;
const SO_DOMAIN: i32 = 39;

const TWO_NODES: &str = r#"daemon { address unix "/run/packetd/sessions.sock"; }
interface "ax0" { ax25 { port "vhf"; id "KZ2X-1"; }; }
interface "nr1" { netrom { id "KZ2X-3"; }; }
interface "nr0" { netrom { id "KZ2X-2"; alias "KZNODE"; }; }
"#;

const NO_NODE: &str = r#"daemon { address unix "/run/packetd/sessions.sock"; }
interface "ax0" { ax25 { port "vhf"; id "KZ2X-1"; }; }
"#;

fn configured(config: &str) -> Interfaces {
    Interfaces::new(Config::parse(config).unwrap().interfaces)
}

fn decide(socket: &mut Seqpacket, call: Call) -> Decision<Seqpacket> {
    socket.decide(call, Association::AnyAddress, Privilege::Unprivileged, &interfaces())
}

fn decide_for(
    socket: &mut Seqpacket,
    call: Call,
    association: Association,
    privilege: Privilege,
) -> Decision<Seqpacket> {
    socket.decide(call, association, privilege, &interfaces())
}

fn refused(errno: Errno) -> Decision<Seqpacket> {
    Decision::Reply(Reply::Failed { errno: errno.raw_os_error() })
}

fn done(data: &[u8]) -> Decision<Seqpacket> {
    Decision::Reply(Reply::Done { result: 0, data: data.to_vec() })
}

fn short(call: [u8; 7]) -> Vec<u8> {
    [&NETROM_FAMILY[..], &call, &PADDING, &NO_DIGIS].concat()
}

fn bind(octets: Vec<u8>) -> Call {
    Call::Bind { address: octets }
}

fn connect(octets: Vec<u8>) -> Call {
    Call::Connect { nonblocking: false, address: octets }
}

fn connect_nonblocking(octets: Vec<u8>) -> Call {
    Call::Connect { nonblocking: true, address: octets }
}

fn listen(backlog: i32) -> Call {
    Call::Listen { backlog }
}

fn setsockopt(name: i32, value: u32) -> Call {
    Call::SetSockOpt { level: SOL_NETROM_LEVEL, name, value: value.to_le_bytes().to_vec() }
}

fn getsockopt(level: i32, name: i32, length: u32) -> Call {
    Call::GetSockOpt { level, name, length }
}

fn alias(alias: &str) -> Alias {
    Alias::parse(alias).unwrap()
}

fn node() -> Name {
    Name { address: id("KZ2X-2"), alias: Some(alias("KZNODE")) }
}

fn user(address: &str) -> Name {
    Name { address: id(address), alias: None }
}

fn place(from: Name, called: &str, options: Vec<Setting>) -> Decision<Seqpacket> {
    Decision::Place(placed(from, called, options))
}

fn placed(from: Name, called: &str, options: Vec<Setting>) -> Place<Netrom> {
    let options = Settings::new(options).unwrap();
    let dial = Dial { destination: Called::Node(id(called)), ssid: None, through: None, options };
    Place { from, dial }
}

fn hold_and_listen(name: Name, user: &str, backlog: i32) -> Decision<Seqpacket> {
    let backlog = Backlog::new(backlog);
    Decision::HoldAndListen(Hold { name, user: id(user), listed_user: None, backlog })
}

fn bound() -> Seqpacket {
    let mut socket = Seqpacket::new();
    assert_eq!(decide(&mut socket, bind(short(KZ2X_2))), done(&[]));
    socket
}

fn connected() -> Seqpacket {
    let mut socket = bound();
    decide(&mut socket, connect(short(G4KLX)));
    assert_eq!(
        socket.connected(Asker::Waiting),
        ConnectOutcome::Reply(Reply::Done { result: 0, data: Vec::new() })
    );
    socket
}

fn listening(socket: &mut Seqpacket, backlog: i32) {
    let Decision::HoldAndListen(hold) = decide(socket, listen(backlog)) else {
        panic!("listen held no name");
    };
    assert_eq!(socket.bound(hold), Reply::Done { result: 0, data: Vec::new() });
}

fn caller() -> Caller {
    Caller {
        remote: Address { node: id("G4KLX"), user: id("N0CALL-7") },
        local: id("KZ2X-2"),
        window: 4,
        through: NeighborLinked {
            neighbor: id("G4KLX"),
            link: Medium {
                port: port::Name::parse("vhf").unwrap(),
                medium: Wire::Wire,
                bit_rate: 1200,
                largest_frame: 330,
            },
        },
    }
}

fn int(socket: &mut Seqpacket, level: i32, name: i32) -> Decision<Seqpacket> {
    decide(socket, getsockopt(level, name, 4))
}

fn answered(socket: &Seqpacket, waiting: u32) -> Answer<Seqpacket> {
    match socket.decide_call(&caller(), waiting, &interfaces()) {
        CallDecision::Answer(answer) => *answer,
        CallDecision::Refuse => panic!("the call was refused"),
    }
}

#[test]
fn bind_to_a_netrom_interfaces_address_holds_no_name_and_its_user_is_that_address() {
    let mut socket = Seqpacket::new();
    assert_eq!(decide(&mut socket, bind(short(KZ2X_2))), done(&[]));
    let name = [&NETROM_FAMILY[..], &KZ2X_2_WRITTEN, &PADDING, &NO_DIGIS].concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&name));
    assert_eq!(decide(&mut socket, connect(short(G4KLX))), place(node(), "G4KLX", Vec::new()));
}

#[test]
fn bind_takes_the_callers_association_for_the_user() {
    let mut socket = Seqpacket::new();
    let association = Association::Address(id("N0CALL-7"));
    let decided =
        decide_for(&mut socket, bind(short(KZ2X_2)), association, Privilege::Unprivileged);
    assert_eq!(decided, done(&[]));
    let name = [&NETROM_FAMILY[..], &KZ2X_2_WRITTEN, &PADDING, &NO_DIGIS].concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&name));
    let placed = place(user("N0CALL-7"), "G4KLX", Vec::new());
    assert_eq!(decide(&mut socket, connect(short(G4KLX))), placed);
}

#[test]
fn a_user_in_the_first_digipeater_is_the_sockets_user_for_the_privileged_alone() {
    let named = full(KZ2X_2, 1, &[N0CALL_7]);
    let association = Association::Address(id("KZ2X-9"));
    let mut socket = Seqpacket::new();
    let decided =
        decide_for(&mut socket, bind(named.clone()), association, Privilege::Unprivileged);
    assert_eq!(decided, refused(Errno::PERM));
    let decided = decide_for(&mut socket, bind(named), association, Privilege::Privileged);
    assert_eq!(decided, done(&[]));
    let placed = place(user("N0CALL-7"), "G4KLX", Vec::new());
    assert_eq!(decide(&mut socket, connect(short(G4KLX))), placed);
}

#[test]
fn bind_to_an_address_no_netrom_interface_has_is_eaddrnotavail_before_eperm() {
    assert_eq!(decide(&mut Seqpacket::new(), bind(short(KZ2X_1))), refused(Errno::ADDRNOTAVAIL));
    assert_eq!(decide(&mut Seqpacket::new(), bind(short(G4KLX))), refused(Errno::ADDRNOTAVAIL));
    let named = bind(full(G4KLX, 1, &[N0CALL_7]));
    assert_eq!(decide(&mut Seqpacket::new(), named), refused(Errno::ADDRNOTAVAIL));
}

#[test]
fn bind_refuses_a_sockaddr_that_does_not_read_with_einval() {
    let mut socket = Seqpacket::new();
    assert_eq!(decide(&mut socket, bind(short(KZ2X_2)[..15].to_vec())), refused(Errno::INVAL));
    let mut ax25 = short(KZ2X_2);
    ax25[0] = 0x03;
    assert_eq!(decide(&mut socket, bind(ax25)), refused(Errno::INVAL));
    assert_eq!(decide(&mut socket, bind(short(NOT_A_CALL))), refused(Errno::INVAL));
    let name = [&NETROM_FAMILY[..], &[0; 7], &PADDING, &NO_DIGIS].concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&name));
}

#[test]
fn a_second_bind_is_einval_whatever_it_names() {
    let mut socket = bound();
    assert_eq!(decide(&mut socket, bind(short(KZ2X_2))), refused(Errno::INVAL));
    assert_eq!(decide(&mut socket, bind(short(G4KLX))), refused(Errno::INVAL));
    assert_eq!(decide(&mut socket, bind(Vec::new())), refused(Errno::INVAL));
}

#[test]
fn connect_holds_the_users_address_and_calls_the_node_with_the_options_set() {
    let mut socket = bound();
    for (name, value) in [(NETROM_T1, 30), (NETROM_T2, 7), (NETROM_N2, 5), (NETROM_T4, 60)] {
        assert_eq!(decide(&mut socket, setsockopt(name, value)), done(&[]));
    }
    assert_eq!(decide(&mut socket, setsockopt(NETROM_IDLE, 2)), done(&[]));
    let options = vec![
        Setting::T1(Duration::from_secs(30)),
        Setting::N2(Bounded::new(5).unwrap()),
        Setting::Busy(Duration::from_secs(60)),
        Setting::Idle(Some(Duration::from_secs(120))),
    ];
    assert_eq!(decide(&mut socket, connect(short(G4KLX))), place(node(), "G4KLX", options));
}

#[test]
fn connect_reads_the_node_from_72_octets_and_ignores_the_digipeaters() {
    let mut socket = bound();
    let called = connect(full(N0CALL_7, 2, &[NOT_A_CALL, G4KLX]));
    assert_eq!(decide(&mut socket, called), place(node(), "N0CALL-7", Vec::new()));
}

#[test]
fn connect_on_an_unbound_socket_binds_it_to_the_first_netrom_interface() {
    let interfaces = configured(TWO_NODES);
    let mut socket = Seqpacket::new();
    let decided = socket.decide(
        connect(short(G4KLX)),
        Association::AnyAddress,
        Privilege::Unprivileged,
        &interfaces,
    );
    assert_eq!(decided, place(user("KZ2X-3"), "G4KLX", Vec::new()));
    let name = [&NETROM_FAMILY[..], &KZ2X_3_WRITTEN, &PADDING, &NO_DIGIS].concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&name));
}

#[test]
fn bind_and_an_unbound_connect_for_a_user_the_policy_refuses_are_eperm() {
    let mut socket = Seqpacket::new();
    for call in [bind(short(KZ2X_2)), connect(short(G4KLX))] {
        let decided = decide_for(&mut socket, call, Association::Refused, Privilege::Unprivileged);
        assert_eq!(decided, refused(Errno::PERM));
    }
    let nowhere =
        decide_for(&mut socket, bind(short(G4KLX)), Association::Refused, Privilege::Unprivileged);
    assert_eq!(nowhere, refused(Errno::ADDRNOTAVAIL));
}

#[test]
fn connect_on_an_unbound_socket_takes_the_callers_association_for_the_user() {
    let mut socket = Seqpacket::new();
    let association = Association::Address(id("N0CALL-7"));
    let called = connect(short(G4KLX));
    let decided = decide_for(&mut socket, called, association, Privilege::Unprivileged);
    assert_eq!(decided, place(user("N0CALL-7"), "G4KLX", Vec::new()));
    let name = [&NETROM_FAMILY[..], &KZ2X_2_WRITTEN, &PADDING, &NO_DIGIS].concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&name));
}

#[test]
fn connect_on_an_unbound_socket_with_no_netrom_interface_is_enetunreach_and_leaves_it_unbound() {
    let interfaces = configured(NO_NODE);
    let mut socket = Seqpacket::new();
    let decided = socket.decide(
        connect(short(G4KLX)),
        Association::AnyAddress,
        Privilege::Unprivileged,
        &interfaces,
    );
    assert_eq!(decided, refused(Errno::NETUNREACH));
    assert_eq!(decide(&mut socket, bind(short(KZ2X_2))), done(&[]));
}

#[test]
fn connect_refuses_an_address_that_does_not_read_with_einval_before_binding() {
    let mut socket = Seqpacket::new();
    assert_eq!(decide(&mut socket, connect(short(G4KLX)[..15].to_vec())), refused(Errno::INVAL));
    assert_eq!(
        decide(&mut socket, connect(full(G4KLX, 0, &[])[..58].to_vec())),
        refused(Errno::INVAL)
    );
    let mut ax25 = short(G4KLX);
    ax25[0] = 0x03;
    assert_eq!(decide(&mut socket, connect(ax25)), refused(Errno::INVAL));
    assert_eq!(decide(&mut socket, connect(short(NOT_A_CALL))), refused(Errno::INVAL));
    let name = [&NETROM_FAMILY[..], &[0; 7], &PADDING, &NO_DIGIS].concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&name));
}

#[test]
fn connect_while_connecting_is_ealready_whatever_the_address() {
    let mut socket = bound();
    decide(&mut socket, connect(short(G4KLX)));
    assert_eq!(decide(&mut socket, connect(short(G4KLX))), refused(Errno::ALREADY));
    assert_eq!(decide(&mut socket, connect(Vec::new())), refused(Errno::ALREADY));
}

#[test]
fn connect_once_connected_or_listening_is_eisconn() {
    assert_eq!(decide(&mut connected(), connect(short(G4KLX))), refused(Errno::ISCONN));
    let mut socket = bound();
    listening(&mut socket, 5);
    assert_eq!(decide(&mut socket, connect(short(G4KLX))), refused(Errno::ISCONN));
    let mut unbound = Seqpacket::new();
    assert_eq!(decide(&mut unbound, listen(5)), done(&[]));
    assert_eq!(decide(&mut unbound, connect(short(G4KLX))), refused(Errno::ISCONN));
}

#[test]
fn a_blocking_connect_that_fails_answers_its_errno_and_leaves_the_socket_bound() {
    let mut socket = bound();
    decide(&mut socket, connect(short(G4KLX)));
    let errno = Reply::Failed { errno: Errno::ADDRINUSE.raw_os_error() };
    assert_eq!(socket.failed(Errno::ADDRINUSE, Asker::Waiting), ConnectOutcome::Reply(errno));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ERROR), done(&[0, 0, 0, 0]));
    assert_eq!(decide(&mut socket, connect(short(G4KLX))), place(node(), "G4KLX", Vec::new()));
}

#[test]
fn a_nonblocking_connect_asks_for_the_filler_and_connects_once_it_is_discarded() {
    let mut socket = bound();
    let decided = decide(&mut socket, connect_nonblocking(short(G4KLX)));
    let place = placed(node(), "G4KLX", Vec::new());
    assert_eq!(decided, Decision::ReplyAndPlace { reply: Reply::Fill, place });
    assert_eq!(socket.reading(), Reading::Nothing);
    assert_eq!(decide(&mut socket, Call::Filled { count: 3 }), refused(Errno::INPROGRESS));
    assert_eq!(socket.connected(Asker::Waiting), ConnectOutcome::DiscardFiller { count: 3 });
    assert_eq!(socket.reading(), Reading::Packets);
    assert_eq!(decide(&mut socket, connect(short(G4KLX))), done(&[]));
    assert_eq!(decide(&mut socket, connect(short(G4KLX))), refused(Errno::ISCONN));
}

#[test]
fn a_nonblocking_connect_refused_reports_so_error_then_econnrefused_once() {
    let mut socket = bound();
    decide(&mut socket, connect_nonblocking(short(G4KLX)));
    assert_eq!(socket.failed(Errno::CONNREFUSED, Asker::Waiting), ConnectOutcome::Nothing);
    let filled = decide(&mut socket, Call::Filled { count: 2 });
    let reply = Reply::Failed { errno: Errno::INPROGRESS.raw_os_error() };
    assert_eq!(filled, Decision::ReplyAndDiscard { reply, count: 2 });
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ERROR), done(&111i32.to_le_bytes()));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ERROR), done(&[0, 0, 0, 0]));
    assert_eq!(decide(&mut socket, connect(short(G4KLX))), refused(Errno::CONNREFUSED));
    assert_eq!(decide(&mut socket, connect(short(G4KLX))), place(node(), "G4KLX", Vec::new()));
}

#[test]
fn listen_holds_the_interfaces_address_with_its_alias_and_listens_once_it_is_held() {
    let mut socket = bound();
    assert_eq!(decide(&mut socket, listen(5)), hold_and_listen(node(), "KZ2X-2", 5));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ACCEPTCONN), done(&[0, 0, 0, 0]));
    listening(&mut socket, 5);
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ACCEPTCONN), done(&[1, 0, 0, 0]));
}

#[test]
fn listen_with_a_user_holds_the_interfaces_address_not_the_users() {
    let mut socket = Seqpacket::new();
    let named = bind(full(KZ2X_2, 1, &[N0CALL_7]));
    assert_eq!(
        decide_for(&mut socket, named, Association::AnyAddress, Privilege::Privileged),
        done(&[])
    );
    assert_eq!(decide(&mut socket, listen(3)), hold_and_listen(node(), "N0CALL-7", 3));
}

#[test]
fn listen_at_an_interface_with_no_alias_advertises_nothing() {
    let interfaces = configured(TWO_NODES);
    let mut socket = Seqpacket::new();
    let decided = socket.decide(
        bind(short(KZ2X_3)),
        Association::AnyAddress,
        Privilege::Unprivileged,
        &interfaces,
    );
    assert_eq!(decided, done(&[]));
    let decided =
        socket.decide(listen(1), Association::AnyAddress, Privilege::Unprivileged, &interfaces);
    assert_eq!(decided, hold_and_listen(user("KZ2X-3"), "KZ2X-3", 1));
}

#[test]
fn listen_on_an_unbound_socket_succeeds_holds_nothing_and_hears_nothing() {
    let mut socket = Seqpacket::new();
    assert_eq!(decide(&mut socket, listen(5)), done(&[]));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ACCEPTCONN), done(&[1, 0, 0, 0]));
    assert_eq!(socket.decide_call(&caller(), 0, &interfaces()), CallDecision::Refuse);
}

#[test]
fn bind_after_listening_unbound_holds_the_interfaces_address_and_listens_there() {
    let mut socket = Seqpacket::new();
    decide(&mut socket, listen(5));
    let decided = decide(&mut socket, bind(short(KZ2X_2)));
    let Decision::HoldAndListen(hold) = decided else { panic!("bind held no name") };
    let user = id("KZ2X-2");
    let backlog = Backlog::new(5);
    let expected = Hold { name: node(), user, listed_user: Some(user), backlog };
    assert_eq!(hold, expected);
    assert_eq!(socket.bound(hold), Reply::Done { result: 0, data: Vec::new() });
    let name = [&NETROM_FAMILY[..], &KZ2X_2_WRITTEN, &PADDING, &NO_DIGIS].concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&name));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ACCEPTCONN), done(&[1, 0, 0, 0]));
    assert!(matches!(socket.decide_call(&caller(), 0, &interfaces()), CallDecision::Answer(_)));
}

#[test]
fn a_second_listen_is_eopnotsupp() {
    let mut socket = bound();
    listening(&mut socket, 5);
    assert_eq!(decide(&mut socket, listen(5)), refused(Errno::OPNOTSUPP));
    let mut unbound = Seqpacket::new();
    decide(&mut unbound, listen(5));
    assert_eq!(decide(&mut unbound, listen(5)), refused(Errno::OPNOTSUPP));
}

#[test]
fn listen_on_a_socket_connecting_connected_or_refused_and_not_asked_again_is_einval() {
    let mut connecting = bound();
    decide(&mut connecting, connect(short(G4KLX)));
    assert_eq!(decide(&mut connecting, listen(5)), refused(Errno::INVAL));
    assert_eq!(decide(&mut connected(), listen(5)), refused(Errno::INVAL));
    let mut refused_once = bound();
    decide(&mut refused_once, connect_nonblocking(short(G4KLX)));
    decide(&mut refused_once, Call::Filled { count: 1 });
    refused_once.failed(Errno::CONNREFUSED, Asker::Waiting);
    assert_eq!(decide(&mut refused_once, listen(5)), refused(Errno::INVAL));
    decide(&mut refused_once, connect(short(G4KLX)));
    assert_eq!(decide(&mut refused_once, listen(5)), hold_and_listen(node(), "KZ2X-2", 5));
}

#[test]
fn a_call_that_rings_is_answered_with_the_options_set_by_a_socket_for_the_caller() {
    let mut socket = bound();
    for (name, value) in [(NETROM_T1, 30), (NETROM_T2, 7), (NETROM_IDLE, 0)] {
        decide(&mut socket, setsockopt(name, value));
    }
    listening(&mut socket, 5);
    let Answer { settings, mut socket, caller } = answered(&socket, 0);
    let expected = vec![Setting::T1(Duration::from_secs(30)), Setting::Idle(None)];
    assert_eq!(settings, Settings::new(expected).unwrap());
    let peer =
        [&NETROM_FAMILY[..], &N0CALL_7_WRITTEN, &PADDING, &ONE_DIGI, &G4KLX_WRITTEN, &[0; 49]]
            .concat();
    assert_eq!(caller, peer);
    let name = [&NETROM_FAMILY[..], &KZ2X_2_WRITTEN, &PADDING, &NO_DIGIS].concat();
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&name));
    assert_eq!(decide(&mut socket, Call::GetPeerName), done(&peer));
    assert_eq!(int(&mut socket, SOL_NETROM_LEVEL, NETROM_T2), done(&[7, 0, 0, 0]));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ACCEPTCONN), done(&[0, 0, 0, 0]));
    assert_eq!(socket.reading(), Reading::Packets);
    assert_eq!(decide(&mut socket, connect(short(G4KLX))), refused(Errno::ISCONN));
}

#[test]
fn a_call_is_refused_when_more_than_the_backlog_wait() {
    let mut socket = bound();
    listening(&mut socket, 2);
    assert!(matches!(socket.decide_call(&caller(), 2, &interfaces()), CallDecision::Answer(_)));
    assert_eq!(socket.decide_call(&caller(), 3, &interfaces()), CallDecision::Refuse);
}

#[test]
fn a_call_to_a_socket_that_does_not_listen_is_refused() {
    assert_eq!(bound().decide_call(&caller(), 0, &interfaces()), CallDecision::Refuse);
    assert_eq!(connected().decide_call(&caller(), 0, &interfaces()), CallDecision::Refuse);
}

#[test]
fn getpeername_is_enotconn_until_connected() {
    let mut socket = Seqpacket::new();
    assert_eq!(decide(&mut socket, Call::GetPeerName), refused(Errno::NOTCONN));
    let mut socket = bound();
    assert_eq!(decide(&mut socket, Call::GetPeerName), refused(Errno::NOTCONN));
    decide(&mut socket, connect(short(G4KLX)));
    assert_eq!(decide(&mut socket, Call::GetPeerName), refused(Errno::NOTCONN));
    let mut socket = bound();
    listening(&mut socket, 5);
    assert_eq!(decide(&mut socket, Call::GetPeerName), refused(Errno::NOTCONN));
}

#[test]
fn getpeername_of_a_call_placed_is_the_sockets_own_user_with_the_node_called() {
    let peer = [&NETROM_FAMILY[..], &KZ2X_2_WRITTEN, &PADDING, &ONE_DIGI, &G4KLX_WRITTEN, &[0; 49]]
        .concat();
    assert_eq!(decide(&mut connected(), Call::GetPeerName), done(&peer));
    let mut socket = Seqpacket::new();
    decide_for(
        &mut socket,
        bind(short(KZ2X_2)),
        Association::Address(id("N0CALL-7")),
        Privilege::Unprivileged,
    );
    decide(&mut socket, connect_nonblocking(short(G4KLX)));
    socket.connected(Asker::Waiting);
    let peer =
        [&NETROM_FAMILY[..], &N0CALL_7_WRITTEN, &PADDING, &ONE_DIGI, &G4KLX_WRITTEN, &[0; 49]]
            .concat();
    assert_eq!(decide(&mut socket, Call::GetPeerName), done(&peer));
}

#[test]
fn an_option_never_set_reads_as_the_kernels_default() {
    let mut socket = Seqpacket::new();
    assert_eq!(int(&mut socket, SOL_NETROM_LEVEL, NETROM_T1), done(&[120, 0, 0, 0]));
    assert_eq!(int(&mut socket, SOL_NETROM_LEVEL, NETROM_T2), done(&[5, 0, 0, 0]));
    assert_eq!(int(&mut socket, SOL_NETROM_LEVEL, NETROM_N2), done(&[3, 0, 0, 0]));
    assert_eq!(int(&mut socket, SOL_NETROM_LEVEL, NETROM_T4), done(&[180, 0, 0, 0]));
    assert_eq!(int(&mut socket, SOL_NETROM_LEVEL, NETROM_IDLE), done(&[0, 0, 0, 0]));
}

#[test]
fn an_option_set_reads_back_cut_to_the_length_asked() {
    let mut socket = Seqpacket::new();
    assert_eq!(decide(&mut socket, setsockopt(NETROM_T1, 0x0102)), done(&[]));
    assert_eq!(int(&mut socket, SOL_NETROM_LEVEL, NETROM_T1), done(&[0x02, 0x01, 0, 0]));
    let asked = getsockopt(SOL_NETROM_LEVEL, NETROM_T1, 2);
    assert_eq!(decide(&mut socket, asked), done(&[0x02, 0x01]));
    let asked = getsockopt(SOL_NETROM_LEVEL, NETROM_T1, 0);
    assert_eq!(decide(&mut socket, asked), done(&[]));
    let asked = getsockopt(SOL_NETROM_LEVEL, NETROM_T1, u32::MAX);
    assert_eq!(decide(&mut socket, asked), refused(Errno::INVAL));
    assert_eq!(int(&mut socket, SOL_NETROM_LEVEL, 4), refused(Errno::NOPROTOOPT));
    assert_eq!(int(&mut socket, SOL_AX25_LEVEL, NETROM_T1), refused(Errno::NOPROTOOPT));
}

#[test]
fn setsockopt_refuses_a_bad_value_an_unknown_option_and_another_level() {
    let mut socket = Seqpacket::new();
    assert_eq!(decide(&mut socket, setsockopt(NETROM_T1, 0)), refused(Errno::INVAL));
    assert_eq!(decide(&mut socket, setsockopt(NETROM_N2, 32)), refused(Errno::INVAL));
    let short_value = Call::SetSockOpt { level: SOL_NETROM_LEVEL, name: NETROM_T1, value: vec![1] };
    assert_eq!(decide(&mut socket, short_value), refused(Errno::INVAL));
    assert_eq!(decide(&mut socket, setsockopt(4, 1)), refused(Errno::NOPROTOOPT));
    let ax25 = Call::SetSockOpt { level: SOL_AX25_LEVEL, name: NETROM_T1, value: vec![1, 0, 0, 0] };
    assert_eq!(decide(&mut socket, ax25), refused(Errno::NOPROTOOPT));
    let socket_level = Call::SetSockOpt { level: SOL_SOCKET, name: SO_RCVBUF, value: vec![0; 4] };
    assert_eq!(decide(&mut socket, socket_level), refused(Errno::NOPROTOOPT));
    assert_eq!(int(&mut socket, SOL_NETROM_LEVEL, NETROM_T1), done(&[120, 0, 0, 0]));
}

#[test]
fn an_option_set_on_a_connected_socket_changes_the_circuit_but_netrom_t2() {
    let mut socket = connected();
    let reply = Reply::Done { result: 0, data: Vec::new() };
    let change = |setting| Decision::ReplyAndChange { reply: reply.clone(), setting };
    let t1 = change(Setting::T1(Duration::from_secs(45)));
    assert_eq!(decide(&mut socket, setsockopt(NETROM_T1, 45)), t1);
    let n2 = change(Setting::N2(Bounded::new(9).unwrap()));
    assert_eq!(decide(&mut socket, setsockopt(NETROM_N2, 9)), n2);
    let busy = change(Setting::Busy(Duration::from_secs(20)));
    assert_eq!(decide(&mut socket, setsockopt(NETROM_T4, 20)), busy);
    let idle = change(Setting::Idle(Some(Duration::from_secs(600))));
    assert_eq!(decide(&mut socket, setsockopt(NETROM_IDLE, 10)), idle);
    assert_eq!(decide(&mut socket, setsockopt(NETROM_T2, 9)), done(&[]));
    assert_eq!(int(&mut socket, SOL_NETROM_LEVEL, NETROM_T2), done(&[9, 0, 0, 0]));
}

#[test]
fn a_timer_of_any_length_is_accepted_and_reads_back_as_set() {
    let mut socket = Seqpacket::new();
    for option in [NETROM_T1, NETROM_T2, NETROM_T4, NETROM_IDLE] {
        for value in [3_601, u32::MAX] {
            assert_eq!(decide(&mut socket, setsockopt(option, value)), done(&[]), "{option}");
            let expected = done(&value.to_le_bytes());
            assert_eq!(int(&mut socket, SOL_NETROM_LEVEL, option), expected, "{option}");
        }
    }
}

const TIMERS_AND_WHAT_PACKETD_IS_GIVEN: [(i32, u32, Setting); 9] = [
    (NETROM_T1, 3_599, Setting::T1(Duration::from_secs(3_599))),
    (NETROM_T1, 3_600, Setting::T1(Duration::from_secs(3_600))),
    (NETROM_T1, 3_601, Setting::T1(Duration::from_secs(3_600))),
    (NETROM_T4, 3_599, Setting::Busy(Duration::from_secs(3_599))),
    (NETROM_T4, 3_600, Setting::Busy(Duration::from_secs(3_600))),
    (NETROM_T4, 3_601, Setting::Busy(Duration::from_secs(3_600))),
    (NETROM_IDLE, 1_439, Setting::Idle(Some(Duration::from_secs(86_340)))),
    (NETROM_IDLE, 1_440, Setting::Idle(Some(Duration::from_secs(86_400)))),
    (NETROM_IDLE, 1_441, Setting::Idle(Some(Duration::from_secs(86_400)))),
];

#[test]
fn a_call_is_placed_and_answered_with_a_timer_no_longer_than_packetd_allows() {
    for (option, value, setting) in TIMERS_AND_WHAT_PACKETD_IS_GIVEN {
        let mut socket = bound();
        assert_eq!(decide(&mut socket, setsockopt(option, value)), done(&[]));
        let placed = place(node(), "G4KLX", vec![setting.clone()]);
        assert_eq!(decide(&mut socket, connect(short(G4KLX))), placed, "{option} {value}");
        let mut listener = bound();
        assert_eq!(decide(&mut listener, setsockopt(option, value)), done(&[]));
        listening(&mut listener, 5);
        let given = Settings::new(vec![setting]).unwrap();
        assert_eq!(answered(&listener, 0).settings, given, "{option} {value}");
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
        assert_eq!(int(&mut socket, SOL_NETROM_LEVEL, option), expected, "{option} {value}");
    }
}

#[test]
fn an_option_set_before_a_call_connects_changes_nothing_on_a_circuit() {
    let mut socket = bound();
    decide(&mut socket, connect(short(G4KLX)));
    assert_eq!(decide(&mut socket, setsockopt(NETROM_T1, 45)), done(&[]));
}

#[test]
fn the_socket_options_are_a_netrom_sequenced_packet_socket_of_protocol_0() {
    let mut socket = Seqpacket::new();
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_TYPE), done(&[5, 0, 0, 0]));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_DOMAIN), done(&[6, 0, 0, 0]));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_PROTOCOL), done(&[0, 0, 0, 0]));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ACCEPTCONN), done(&[0, 0, 0, 0]));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ERROR), done(&[0, 0, 0, 0]));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_RCVBUF), refused(Errno::NOPROTOOPT));
    assert_eq!(decide(&mut socket, getsockopt(SOL_SOCKET, SO_DOMAIN, 1)), done(&[6]));
}

#[test]
fn packets_are_written_and_received_as_they_are() {
    let socket = connected();
    let packet = Bytes::from_static(b"\xf0hello");
    assert_eq!(socket.written(packet.clone()), Written::Send(packet.clone()));
    assert_eq!(socket.received(packet.clone()), packet);
    assert_eq!(socket.written(Bytes::new()), Written::Send(Bytes::new()));
}

#[test]
fn only_a_connected_socket_is_read() {
    assert_eq!(Seqpacket::new().reading(), Reading::Nothing);
    assert_eq!(bound().reading(), Reading::Nothing);
    let mut socket = bound();
    listening(&mut socket, 5);
    assert_eq!(socket.reading(), Reading::Nothing);
    assert_eq!(connected().reading(), Reading::Packets);
}

#[test]
fn an_ioctl_other_than_the_routing_ioctls_is_einval_and_shutdown_and_sendto_are_eopnotsupp() {
    let mut socket = connected();
    for request in [0x89e0, 0x89e3, 0x5411, 0x541b] {
        let ioctl = Call::Ioctl { request, argument: Vec::new() };
        assert_eq!(decide(&mut socket, ioctl), refused(Errno::INVAL), "{request:#x}");
    }
    assert_eq!(decide(&mut socket, Call::Shutdown { how: 1 }), refused(Errno::OPNOTSUPP));
    let sendto = Call::SendTo { flags: 0, address: short(G4KLX), payload: b"x".to_vec() };
    assert_eq!(decide(&mut socket, sendto), refused(Errno::OPNOTSUPP));
}

#[test]
fn a_failed_call_is_the_errno_linux_netrom_gives() {
    let no_route = packet::NotConnected::Failed(Cause::Local(Local::NoRoute));
    assert_eq!(Seqpacket::connect_failed(&no_route), Errno::NETUNREACH);
}

#[test]
fn the_same_address_is_the_same_name_whether_a_socket_connects_from_it_or_listens_at_it() {
    let mut connecting = bound();
    let Decision::Place(place) = decide(&mut connecting, connect(short(G4KLX))) else {
        panic!("connect placed no call");
    };
    let mut listener = bound();
    let Decision::HoldAndListen(hold) = decide(&mut listener, listen(5)) else {
        panic!("listen held no name");
    };
    assert_eq!(place.from, Seqpacket::name(&hold));
}

#[test]
fn a_name_is_bound_at_packetd_as_a_station_advertising_its_alias_at_quality_255() {
    let advertisement = Advertisement { alias: alias("KZNODE"), quality: Quality::MAX };
    let expected = Bind {
        name: wire::Name::Station { id: id("KZ2X-2"), advertise: vec![advertisement] },
        backlog: None,
        answer_time: None,
    };
    assert_eq!(Netrom::bind(&node()), expected);
    let expected = Bind {
        name: wire::Name::Station { id: id("N0CALL-7"), advertise: Vec::new() },
        backlog: None,
        answer_time: None,
    };
    assert_eq!(Netrom::bind(&user("N0CALL-7")), expected);
}

#[test]
fn a_name_is_shown_with_its_alias() {
    assert_eq!(node().to_string(), "KZ2X-2 advertising KZNODE");
    assert_eq!(user("N0CALL-7").to_string(), "N0CALL-7");
}

fn line_of(socket: &Seqpacket, status: Option<&CircuitStatus<Netrom>>) -> Option<String> {
    let numbers = NeighborNumbers::default();
    let reported = status.map_or(Reported::Nothing, Reported::Status);
    socket.line(Cookie::new(0x2a), Inode::new(4711), reported, &interfaces(), &numbers, at(0))
}

fn circuit_status() -> CircuitStatus<Netrom> {
    let established = wire::Established {
        remote: Address { node: id("G4KLX"), user: id("G4KLX") },
        local: Address { node: id("KZ2X"), user: id("KZ2X-2") },
        window: 7,
        largest_packet: 236,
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
            sequence: SequenceNumbers { send: 200, receive: 17, acknowledged: 198 },
            ..Figures::default()
        },
        call: None,
    }
}

#[test]
fn a_netrom_socket_not_bound_has_no_line_even_listening() {
    let mut listening_unbound = Seqpacket::new();
    assert_eq!(decide(&mut listening_unbound, listen(5)), done(&[]));
    for socket in [Seqpacket::new(), listening_unbound] {
        assert_eq!(line_of(&socket, None), None);
    }
}

#[test]
fn a_bound_netrom_socket_has_its_user_and_interface_with_no_destination_in_the_state_disconnected()
{
    let expected = "KZ2X-2    *         KZ2X-2    nr0  00/00 00/00  0   0   0   0   0/120  0/05   0/180   0/000  0/03   4     0     0 4711\n";
    assert_eq!(line_of(&bound(), None).as_deref(), Some(expected));
    let mut associated = Seqpacket::new();
    let bind = bind(short(KZ2X_2));
    let decided = decide_for(
        &mut associated,
        bind,
        Association::Address(id("KZ2X-3")),
        Privilege::Unprivileged,
    );
    assert_eq!(decided, done(&[]));
    let expected = "KZ2X-3    *         KZ2X-2    nr0  00/00 00/00  0   0   0   0   0/120  0/05   0/180   0/000  0/03   4     0     0 4711\n";
    assert_eq!(line_of(&associated, None).as_deref(), Some(expected));
}

#[test]
fn a_netrom_socket_bound_and_then_set_listening_has_no_user() {
    let mut listener = bound();
    listening(&mut listener, 5);
    let expected = "*         *         KZ2X-2    nr0  00/00 00/00  0   0   0   0   0/120  0/05   0/180   0/000  0/03   4     0     0 4711\n";
    assert_eq!(line_of(&listener, None).as_deref(), Some(expected));
}

#[test]
fn a_netrom_socket_set_listening_and_then_bound_has_its_user() {
    let mut listener = Seqpacket::new();
    assert_eq!(decide(&mut listener, listen(5)), done(&[]));
    let bind = bind(short(KZ2X_2));
    let decided = decide_for(
        &mut listener,
        bind,
        Association::Address(id("KZ2X-3")),
        Privilege::Unprivileged,
    );
    let Decision::HoldAndListen(hold) = decided else { panic!("bind held no name") };
    assert_eq!(listener.bound(hold), Reply::Done { result: 0, data: Vec::new() });
    let expected = "KZ2X-3    *         KZ2X-2    nr0  00/00 00/00  0   0   0   0   0/120  0/05   0/180   0/000  0/03   4     0     0 4711\n";
    assert_eq!(line_of(&listener, None).as_deref(), Some(expected));
}

#[test]
fn a_netrom_socket_placing_a_call_has_the_node_called_and_its_options_awaiting_connection() {
    let mut socket = bound();
    for (name, value) in [(NETROM_T1, 30), (NETROM_N2, 5)] {
        assert_eq!(decide(&mut socket, setsockopt(name, value)), done(&[]));
    }
    decide(&mut socket, connect_nonblocking(short(G4KLX)));
    let expected = "KZ2X-2    G4KLX-0   KZ2X-2    nr0  00/00 00/00  1   0   0   0   0/030  0/05   0/180   0/000  0/05   4     0     0 4711\n";
    assert_eq!(line_of(&socket, None).as_deref(), Some(expected));
}

#[test]
fn a_connected_netrom_socket_has_its_circuits_window_and_unsent_from_its_status_or_else_the_default()
 {
    let socket = connected();
    let expected = "KZ2X-2    G4KLX-0   KZ2X-2    nr0  00/00 00/00  3 200  17 198   0/120  0/05   0/180   0/000  0/03   7   100     0 4711\n";
    assert_eq!(line_of(&socket, Some(&circuit_status())).as_deref(), Some(expected));
    let expected = "KZ2X-2    G4KLX-0   KZ2X-2    nr0  00/00 00/00  3   0   0   0   0/120  0/05   0/180   0/000  0/03   4     0     0 4711\n";
    assert_eq!(line_of(&socket, None).as_deref(), Some(expected));
}

#[test]
fn a_netrom_socket_made_for_a_call_has_the_callers_user_and_node_and_the_listeners_options() {
    let mut listener = bound();
    for (name, value) in [(NETROM_T1, 45), (NETROM_T2, 2), (NETROM_N2, 7), (NETROM_T4, 90)] {
        assert_eq!(decide(&mut listener, setsockopt(name, value)), done(&[]));
    }
    assert_eq!(decide(&mut listener, setsockopt(NETROM_IDLE, 15)), done(&[]));
    let expected = "KZ2X-2    *         KZ2X-2    nr0  00/00 00/00  0   0   0   0   0/045  0/02   0/090   0/015  0/07   4     0     0 4711\n";
    assert_eq!(line_of(&listener, None).as_deref(), Some(expected));
    listening(&mut listener, 5);
    let Answer { socket, .. } = answered(&listener, 0);
    let expected = "N0CALL-7  G4KLX-0   KZ2X-2    nr0  00/00 00/00  3   0   0   0   0/045  0/02   0/090   0/015  0/07   4     0     0 4711\n";
    assert_eq!(line_of(&socket, None).as_deref(), Some(expected));
}

const SIOCADDRT: u64 = 0x890b;
const SIOCDELRT: u64 = 0x890c;
const SIOCNRDECOBS: u64 = 0x89e2;
const NETROM_NEIGH: i32 = 0;
const NETROM_NODE: i32 = 1;

fn nr_route(kind: i32, device: &[u8], quality: u32, digipeaters: &[[u8; 7]]) -> Vec<u8> {
    let mut named = [0; 16];
    named[..device.len()].copy_from_slice(device);
    let count = digipeaters.len() as u32;
    let mut octets = [
        &kind.to_le_bytes()[..],
        &N0CALL_7,
        &named,
        &[0],
        &quality.to_le_bytes(),
        &[0; 7],
        &[0; 7],
        &[0, 0],
        &0_u32.to_le_bytes(),
        &count.to_le_bytes(),
    ]
    .concat();
    octets.extend(digipeaters.iter().flatten());
    octets.resize(112, 0);
    octets
}

fn ioctl(request: u64, argument: Vec<u8>) -> Call {
    Call::Ioctl { request, argument }
}

fn as_superuser(call: Call) -> Decision<Seqpacket> {
    decide_for(&mut connected(), call, Association::AnyAddress, Privilege::Privileged)
}

fn vhf() -> port::Name {
    port::Name::parse("vhf").unwrap()
}

#[test]
fn siocaddrt_for_a_neighbor_asks_packetd_to_add_it_with_its_quality_on_the_ports_device() {
    let added = ioctl(SIOCADDRT, nr_route(NETROM_NEIGH, b"ax0", 200, &[G4KLX]));
    let change = Change::AddNetrom {
        port: vhf(),
        address: id("N0CALL-7"),
        via: urf::wire::ax25::Path::new(vec![id("G4KLX")]).unwrap(),
        quality: Quality::new(200).unwrap(),
    };
    assert_eq!(as_superuser(added), Decision::Ask(Ask::Route(change)));
}

#[test]
fn siocdelrt_for_a_neighbor_asks_packetd_to_remove_it_and_one_it_lacks_is_einval() {
    let deleted = ioctl(SIOCDELRT, nr_route(NETROM_NEIGH, b"ax0", 0, &[]));
    let change = Change::RemoveNetrom { port: vhf(), address: id("N0CALL-7") };
    assert_eq!(as_superuser(deleted), Decision::Ask(Ask::Route(change)));
}

#[test]
fn a_route_to_a_node_is_eopnotsupp_added_or_deleted() {
    for request in [SIOCADDRT, SIOCDELRT] {
        let node = ioctl(request, nr_route(NETROM_NODE, b"ax0", 200, &[]));
        assert_eq!(as_superuser(node), refused(Errno::OPNOTSUPP), "{request:#x}");
    }
}

#[test]
fn a_route_on_a_device_that_is_no_ax25_interface_of_lsockemuds_is_einval_before_eopnotsupp() {
    for device in [&b"nr0"[..], b"rose0", b"ax9", b""] {
        for kind in [NETROM_NEIGH, NETROM_NODE] {
            for request in [SIOCADDRT, SIOCDELRT] {
                let asked = ioctl(request, nr_route(kind, device, 200, &[]));
                assert_eq!(as_superuser(asked), refused(Errno::INVAL), "{device:?} {kind}");
            }
        }
    }
}

#[test]
fn siocnrdecobs_succeeds_and_asks_nothing() {
    assert_eq!(as_superuser(ioctl(SIOCNRDECOBS, Vec::new())), done(&[]));
}

#[test]
fn the_routing_ioctls_from_a_user_other_than_the_superuser_and_lsockemuds_are_eperm() {
    for request in [SIOCADDRT, SIOCDELRT, SIOCNRDECOBS] {
        for argument in [nr_route(NETROM_NEIGH, b"ax0", 200, &[]), Vec::new()] {
            let decided = decide(&mut connected(), ioctl(request, argument));
            assert_eq!(decided, refused(Errno::PERM), "{request:#x}");
        }
    }
}

fn at(nanoseconds: u64) -> Monotonic {
    Monotonic { nanoseconds }
}

fn ended_by(reason: Ended) -> packet::Closed<Netrom> {
    packet::Closed::Ended(Cause::Protocol(reason))
}

fn failed_with(errno: Errno) -> Reply {
    Reply::Failed { errno: errno.raw_os_error() }
}

#[test]
fn an_empty_read_on_a_connected_socket_is_nothing_wrong() {
    let mut socket = connected();
    assert_eq!(socket.empty_read(at(50)), Reply::Done { result: 0, data: Vec::new() });
}

#[test]
fn after_an_orderly_disconnect_an_empty_read_is_enotconn_whenever_it_began() {
    let mut socket = connected();
    socket.ended(&ended_by(Ended::Disconnected), at(100));
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::NOTCONN));
    assert_eq!(socket.empty_read(at(150)), failed_with(Errno::NOTCONN));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ERROR), done(&[0, 0, 0, 0]));
}

#[test]
fn a_read_waiting_when_the_circuit_timed_out_is_etimedout_once_and_then_enotconn() {
    let mut socket = connected();
    socket.ended(&ended_by(Ended::TimedOut), at(100));
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::TIMEDOUT));
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::NOTCONN));
}

#[test]
fn a_read_begun_after_the_circuit_timed_out_is_enotconn_and_so_error_is_etimedout_once() {
    let mut socket = connected();
    socket.ended(&ended_by(Ended::TimedOut), at(100));
    assert_eq!(socket.empty_read(at(150)), failed_with(Errno::NOTCONN));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ERROR), done(&[110, 0, 0, 0]));
    assert_eq!(int(&mut socket, SOL_SOCKET, SO_ERROR), done(&[0, 0, 0, 0]));
}

#[test]
fn a_read_waiting_when_the_far_end_reset_the_circuit_is_econnreset_once() {
    let mut socket = connected();
    socket.ended(&ended_by(Ended::Reset), at(100));
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::CONNRESET));
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::NOTCONN));
}

#[test]
fn a_socket_whose_circuit_has_ended_keeps_its_name_has_no_peer_and_cannot_listen() {
    let mut socket = connected();
    let named = decide(&mut socket, Call::GetSockName);
    socket.ended(&ended_by(Ended::Disconnected), at(100));
    assert_eq!(decide(&mut socket, Call::GetSockName), named);
    assert_eq!(decide(&mut socket, Call::GetPeerName), refused(Errno::NOTCONN));
    assert_eq!(decide(&mut socket, connect(short(G4KLX))), refused(Errno::NOTCONN));
    assert_eq!(decide(&mut socket, listen(5)), refused(Errno::INVAL));
    assert_eq!(socket.reading(), Reading::Nothing);
}
