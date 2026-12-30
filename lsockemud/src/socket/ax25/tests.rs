// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use rax25_wire::{Call, Monotonic, Reply};
use rustix::io::Errno;
use rustix::process::Uid;
use urf::ax25::wire::{
    CallStatus, Caller, ClientPid, Dial, Effective, Ended, Established, Path, Setting, Version,
};
use urf::ax25::{N2, T1};
use urf::packet;
use urf::packet::calls::{Ax25, Cause, CircuitStatus, Figures, SequenceNumbers};
use urf::packet::link::{Link, Medium};
use urf::packet::wire::{Bounded, Settings, State as CircuitState};
use urf::station::testing::id;
use urf::{interface, port};

use super::*;
use crate::associations;
use crate::config::User;
use crate::linux::ax25::{Action, Control};
use crate::linux::proc::NeighborNumbers;
use crate::pair::{Cookie, Inode};
use crate::routes::Change;
use crate::socket::{Asker, ConnectOutcome, Controlled, Reading};
use crate::testing::addresses::{
    G4KLX, G4KLX_WRITTEN, KZ2X_1, KZ2X_1_WRITTEN, KZ2X_2, KZ2X_2_WRITTEN, KZ2X_7, KZ2X_7_WRITTEN,
    N0CALL, N0CALL_WRITTEN, NULL,
};
use crate::testing::calls::{
    bind, connect, connect_nonblocking, getsockopt, ioctl, listen, set_error,
};
use crate::testing::connection::{decide, done, refused};
use crate::testing::{interfaces, short_sockaddr_ax25 as short, sockaddr_ax25, to_n0call};

const SOL_SOCKET: i32 = 1;
const SOL_AX25_LEVEL: i32 = 257;
const SO_TYPE: i32 = 3;
const SO_ERROR: i32 = 4;
const SO_RCVBUF: i32 = 8;
const SO_BINDTODEVICE: i32 = 25;
const SO_ACCEPTCONN: i32 = 30;
const SO_PROTOCOL: i32 = 38;
const SO_DOMAIN: i32 = 39;
const AX25_T1: i32 = 2;
const AX25_T3: i32 = 4;
const AX25_T2: i32 = 5;
const AX25_IDLE: i32 = 9;

fn text() -> Connection {
    Connection::new(CircuitKind::Packet, ClientPid::TEXT)
}

fn setsockopt(name: i32, value: &[u8]) -> Call {
    Call::SetSockOpt { level: SOL_AX25_LEVEL, name, value: value.to_vec() }
}

fn int(value: u32) -> [u8; 4] {
    value.to_le_bytes()
}

fn port(interface: &str, name: &str, address: &str) -> Port {
    Port {
        interface: interface::Name::parse(interface).unwrap(),
        name: name.parse::<port::Name>().unwrap(),
        id: id(address),
    }
}

fn vhf() -> Port {
    port("ax0", "vhf", "KZ2X-1")
}

fn hf() -> Port {
    port("ax1", "hf", "KZ2X-2")
}

fn hold(address: &str, on: Ports<Port>) -> Decision<Connection> {
    Decision::Hold(Holding::Station(Hold { address: id(address), on }))
}

fn bound(address: &str, on: Ports<Port>) -> Connection {
    let mut socket = text();
    assert_eq!(
        socket.bound(Holding::Station(Hold { address: id(address), on })),
        Reply::Done { result: 0, data: Vec::new() }
    );
    socket
}

fn bound_on_vhf() -> Connection {
    bound("KZ2X-7", Ports::One(vhf()))
}

fn from(address: &str, port: &str) -> Name {
    Name {
        address: id(address),
        ports: Ports::One(port.parse::<port::Name>().unwrap()),
        role: Role::Station,
    }
}

fn dial(via: Path, port: &str, options: Vec<Setting>) -> Dial {
    Dial {
        destination: id("N0CALL"),
        ssid: None,
        via,
        port: Some(port.parse::<port::Name>().unwrap()),
        mode: None,
        options: Settings::new(options).unwrap(),
        behalf: None,
    }
}

fn place(settings: Vec<Setting>) -> Place<Ax25> {
    place_carrying(Setting::Pid(ClientPid::TEXT), settings)
}

fn place_carrying(carried: Setting, settings: Vec<Setting>) -> Place<Ax25> {
    let options = [vec![carried], settings].concat();
    let via = Path::new(vec![id("G4KLX")]).unwrap();
    Place { from: Origin::Held(from("KZ2X-7", "vhf")), dial: dial(via, "vhf", options) }
}

fn placing(settings: Vec<Setting>) -> Decision<Connection> {
    Decision::Place(place(settings))
}

fn placing_every_pid(settings: Vec<Setting>) -> Decision<Connection> {
    Decision::Place(place_carrying(Setting::EveryPid(true), settings))
}

fn connected() -> Connection {
    let mut socket = bound_on_vhf();
    assert_eq!(decide(&mut socket, connect(to_n0call())), placing(Vec::new()));
    assert_eq!(
        socket.connected(Asker::Waiting),
        ConnectOutcome::Reply(Reply::Done { result: 0, data: Vec::new() })
    );
    socket
}

fn so_error(socket: &mut Connection) -> Decision<Connection> {
    decide(socket, getsockopt(SOL_SOCKET, SO_ERROR, 4))
}

#[test]
fn bind_to_a_ports_own_address_holds_it_on_that_port() {
    let decided = decide(&mut text(), bind(short(KZ2X_1)));
    assert_eq!(decided, hold("KZ2X-1", Ports::One(vhf())));
    let decided = decide(&mut text(), bind(sockaddr_ax25(KZ2X_2, 0, &[])));
    assert_eq!(decided, hold("KZ2X-2", Ports::One(hf())));
}

#[test]
fn bind_with_a_ports_address_in_the_only_digipeater_slot_holds_the_address_on_that_port() {
    let decided = decide(&mut text(), bind(sockaddr_ax25(KZ2X_7, 1, &[KZ2X_2])));
    assert_eq!(decided, hold("KZ2X-7", Ports::One(hf())));
}

#[test]
fn bind_with_the_null_address_in_the_only_digipeater_slot_holds_the_address_on_every_port() {
    let decided = decide(&mut text(), bind(sockaddr_ax25(KZ2X_7, 1, &[NULL])));
    assert_eq!(decided, hold("KZ2X-7", Ports::Every));
}

#[test]
fn bind_with_two_digipeaters_finds_the_port_by_the_address_given() {
    let decided = decide(&mut text(), bind(sockaddr_ax25(KZ2X_1, 2, &[KZ2X_2, NULL])));
    assert_eq!(decided, hold("KZ2X-1", Ports::One(vhf())));
}

#[test]
fn bind_to_an_address_that_is_no_ports_is_eaddrnotavail() {
    assert_eq!(decide(&mut text(), bind(short(G4KLX))), refused(Errno::ADDRNOTAVAIL));
    let slot = sockaddr_ax25(KZ2X_7, 1, &[G4KLX]);
    assert_eq!(decide(&mut text(), bind(slot)), refused(Errno::ADDRNOTAVAIL));
}

#[test]
fn bind_holds_the_users_association_and_finds_the_port_by_the_address_given() {
    let interfaces = interfaces();
    let association = Association::Address(id("KZ2X-3"));
    let decided =
        text().decide(bind(short(KZ2X_1)), association, Privilege::Unprivileged, &interfaces);
    assert_eq!(decided, hold("KZ2X-3", Ports::One(vhf())));
    let slot = sockaddr_ax25(G4KLX, 1, &[KZ2X_2]);
    let decided = text().decide(bind(slot), association, Privilege::Unprivileged, &interfaces);
    assert_eq!(decided, hold("KZ2X-3", Ports::One(hf())));
    let association = Association::Address(id("KZ2X-1"));
    let decided =
        text().decide(bind(short(G4KLX)), association, Privilege::Unprivileged, &interfaces);
    assert_eq!(decided, refused(Errno::ADDRNOTAVAIL));
}

#[test]
fn bind_for_a_user_the_policy_refuses_is_eacces_before_the_port_or_an_earlier_bind_is_looked_at() {
    for mut socket in [text(), bound_on_vhf()] {
        for address in [KZ2X_1, G4KLX] {
            let decided = socket.decide(
                bind(short(address)),
                Association::Refused,
                Privilege::Unprivileged,
                &interfaces(),
            );
            assert_eq!(decided, refused(Errno::ACCESS));
        }
        let no_sockaddr = socket.decide(
            bind(Vec::new()),
            Association::Refused,
            Privilege::Unprivileged,
            &interfaces(),
        );
        assert_eq!(no_sockaddr, refused(Errno::INVAL));
    }
}

#[test]
fn bind_after_so_bindtodevice_holds_the_address_on_that_device() {
    let mut socket = text();
    assert_eq!(decide(&mut socket, setsockopt(SO_BINDTODEVICE, b"ax1\0")), done(&[]));
    assert_eq!(decide(&mut socket, bind(short(G4KLX))), hold("G4KLX", Ports::One(hf())));
}

#[test]
fn bind_of_a_malformed_address_is_einval() {
    assert_eq!(decide(&mut text(), bind(short(KZ2X_1)[..15].to_vec())), refused(Errno::INVAL));
    let mut netrom = short(KZ2X_1);
    netrom[0] = 6;
    assert_eq!(decide(&mut text(), bind(netrom)), refused(Errno::INVAL));
}

#[test]
fn a_second_bind_is_einval() {
    let mut socket = bound_on_vhf();
    assert_eq!(decide(&mut socket, bind(short(KZ2X_1))), refused(Errno::INVAL));
}

#[test]
fn connect_on_an_unbound_socket_is_einval() {
    assert_eq!(decide(&mut text(), connect(to_n0call())), refused(Errno::INVAL));
}

#[test]
fn connect_on_a_socket_bound_on_every_port_is_ehostunreach() {
    let mut socket = bound("KZ2X-7", Ports::Every);
    assert_eq!(decide(&mut socket, connect(to_n0call())), refused(Errno::HOSTUNREACH));
}

#[test]
fn connect_places_a_call_by_its_digipeaters_on_the_sockets_port_under_its_pid() {
    let mut socket = bound("KZ2X-7", Ports::One(hf()));
    let decided = decide(&mut socket, connect(sockaddr_ax25(N0CALL, 2, &[G4KLX, KZ2X_1])));
    let via = Path::new(vec![id("G4KLX"), id("KZ2X-1")]).unwrap();
    let options = vec![Setting::Pid(ClientPid::TEXT)];
    let expected =
        Place { from: Origin::Held(from("KZ2X-7", "hf")), dial: dial(via, "hf", options) };
    assert_eq!(decided, Decision::Place(expected));
}

#[test]
fn a_connect_of_sixteen_octets_places_a_call_with_no_digipeaters() {
    let pid = ClientPid::try_from(0x06).unwrap();
    let mut socket = Connection::new(CircuitKind::Packet, pid);
    socket.bound(Holding::Station(Hold { address: id("KZ2X-7"), on: Ports::One(vhf()) }));
    let options = vec![Setting::Pid(pid)];
    let expected = Place {
        from: Origin::Held(from("KZ2X-7", "vhf")),
        dial: dial(Path::DIRECT, "vhf", options),
    };
    assert_eq!(decide(&mut socket, connect(short(N0CALL))), Decision::Place(expected));
}

#[test]
fn connect_through_the_null_address_is_einval() {
    let mut socket = bound_on_vhf();
    let through_null = sockaddr_ax25(N0CALL, 1, &[NULL]);
    assert_eq!(decide(&mut socket, connect(through_null)), refused(Errno::INVAL));
}

#[test]
fn a_blocking_connect_is_answered_when_the_call_connects() {
    let mut socket = connected();
    let peer = to_n0call();
    assert_eq!(decide(&mut socket, Call::GetPeerName), done(&peer));
}

#[test]
fn a_blocking_connect_that_fails_is_answered_with_the_errno_and_leaves_the_socket_bound() {
    let mut socket = bound_on_vhf();
    decide(&mut socket, connect(to_n0call()));
    let failed = Reply::Failed { errno: Errno::TIMEDOUT.raw_os_error() };
    assert_eq!(socket.failed(Errno::TIMEDOUT, Asker::Waiting), ConnectOutcome::Reply(failed));
    assert_eq!(so_error(&mut socket), done(&[0, 0, 0, 0]));
    assert_eq!(decide(&mut socket, Call::GetPeerName), refused(Errno::NOTCONN));
    assert_eq!(decide(&mut socket, connect(to_n0call())), placing(Vec::new()));
}

#[test]
fn a_call_that_connects_once_the_asker_is_gone_has_no_reply_and_the_next_connect_is_0() {
    let mut socket = bound_on_vhf();
    decide(&mut socket, connect(to_n0call()));
    assert_eq!(socket.connected(Asker::Gone), ConnectOutcome::Nothing);
    assert_eq!(socket.reading(), Reading::Packets);
    assert_eq!(so_error(&mut socket), done(&[0, 0, 0, 0]));
    assert_eq!(decide(&mut socket, connect(to_n0call())), done(&[]));
    assert_eq!(decide(&mut socket, connect(to_n0call())), refused(Errno::ISCONN));
}

#[test]
fn a_call_that_fails_once_the_asker_is_gone_leaves_its_errno_for_so_error_and_then_econnrefused() {
    let mut socket = bound_on_vhf();
    decide(&mut socket, connect(to_n0call()));
    assert_eq!(socket.failed(Errno::TIMEDOUT, Asker::Gone), ConnectOutcome::Nothing);
    assert_eq!(so_error(&mut socket), done(&[110, 0, 0, 0]));
    assert_eq!(decide(&mut socket, connect(to_n0call())), refused(Errno::CONNREFUSED));
    assert_eq!(decide(&mut socket, connect(to_n0call())), placing(Vec::new()));
}

#[test]
fn an_asker_gone_after_its_reply_changes_nothing_of_a_nonblocking_connect() {
    let mut socket = bound_on_vhf();
    decide(&mut socket, connect_nonblocking(to_n0call()));
    decide(&mut socket, Call::Filled { count: 3 });
    assert_eq!(socket.connected(Asker::Gone), ConnectOutcome::DiscardFiller { count: 3 });
}

#[test]
fn a_nonblocking_connect_is_fill_then_einprogress_and_the_outcome_discards_the_filler() {
    let mut socket = bound_on_vhf();
    let decided = decide(&mut socket, connect_nonblocking(to_n0call()));
    assert_eq!(decided, Decision::ReplyAndPlace { reply: Reply::Fill, place: place(Vec::new()) });
    assert_eq!(decide(&mut socket, Call::Filled { count: 3 }), refused(Errno::INPROGRESS));
    assert_eq!(socket.connected(Asker::Waiting), ConnectOutcome::DiscardFiller { count: 3 });
    assert_eq!(so_error(&mut socket), done(&[0, 0, 0, 0]));
    assert_eq!(decide(&mut socket, connect(to_n0call())), done(&[]));
    assert_eq!(decide(&mut socket, connect(to_n0call())), refused(Errno::ISCONN));
}

#[test]
fn a_nonblocking_connect_that_fails_leaves_its_errno_for_so_error_to_read_once() {
    let mut socket = bound_on_vhf();
    decide(&mut socket, connect_nonblocking(to_n0call()));
    decide(&mut socket, Call::Filled { count: 2 });
    assert_eq!(
        socket.failed(Errno::TIMEDOUT, Asker::Waiting),
        ConnectOutcome::DiscardFiller { count: 2 }
    );
    assert_eq!(so_error(&mut socket), done(&[110, 0, 0, 0]));
    assert_eq!(so_error(&mut socket), done(&[0, 0, 0, 0]));
}

#[test]
fn a_connect_after_a_nonblocking_connect_failed_is_econnrefused_and_then_places_a_call() {
    let mut socket = bound_on_vhf();
    decide(&mut socket, connect_nonblocking(to_n0call()));
    decide(&mut socket, Call::Filled { count: 2 });
    socket.failed(Errno::TIMEDOUT, Asker::Waiting);
    assert_eq!(decide(&mut socket, connect(to_n0call())), refused(Errno::CONNREFUSED));
    assert_eq!(decide(&mut socket, connect(to_n0call())), placing(Vec::new()));
}

#[test]
fn a_blocking_connect_that_fails_clears_an_error_left_unread() {
    let mut socket = bound_on_vhf();
    decide(&mut socket, connect_nonblocking(to_n0call()));
    decide(&mut socket, Call::Filled { count: 2 });
    socket.failed(Errno::TIMEDOUT, Asker::Waiting);
    decide(&mut socket, connect(to_n0call()));
    decide(&mut socket, connect(to_n0call()));
    socket.failed(Errno::CONNREFUSED, Asker::Waiting);
    assert_eq!(so_error(&mut socket), done(&[0, 0, 0, 0]));
}

#[test]
fn an_outcome_before_filled_leaves_the_filler_for_filled_to_discard() {
    let mut socket = bound_on_vhf();
    decide(&mut socket, connect_nonblocking(to_n0call()));
    assert_eq!(socket.connected(Asker::Waiting), ConnectOutcome::Nothing);
    let decided = decide(&mut socket, Call::Filled { count: 4 });
    let einprogress = Reply::Failed { errno: Errno::INPROGRESS.raw_os_error() };
    assert_eq!(decided, Decision::ReplyAndDiscard { reply: einprogress, count: 4 });
    assert_eq!(decide(&mut socket, connect(to_n0call())), done(&[]));
}

#[test]
fn a_failure_before_filled_leaves_the_filler_for_filled_to_discard() {
    let mut socket = bound_on_vhf();
    decide(&mut socket, connect_nonblocking(to_n0call()));
    assert_eq!(socket.failed(Errno::CONNREFUSED, Asker::Waiting), ConnectOutcome::Nothing);
    let decided = decide(&mut socket, Call::Filled { count: 1 });
    let einprogress = Reply::Failed { errno: Errno::INPROGRESS.raw_os_error() };
    assert_eq!(decided, Decision::ReplyAndDiscard { reply: einprogress, count: 1 });
    assert_eq!(so_error(&mut socket), done(&[111, 0, 0, 0]));
}

#[test]
fn the_end_is_read_once_connected_and_not_before_the_filler_is_discarded() {
    assert_eq!(text().reading(), Reading::Nothing);
    let mut socket = bound_on_vhf();
    assert_eq!(socket.reading(), Reading::Nothing);
    decide(&mut socket, connect_nonblocking(to_n0call()));
    assert_eq!(socket.reading(), Reading::Nothing);
    socket.connected(Asker::Waiting);
    assert_eq!(socket.reading(), Reading::Nothing);
    decide(&mut socket, Call::Filled { count: 4 });
    assert_eq!(socket.reading(), Reading::Packets);
    let mut socket = bound_on_vhf();
    decide(&mut socket, connect_nonblocking(to_n0call()));
    decide(&mut socket, Call::Filled { count: 4 });
    assert_eq!(socket.reading(), Reading::Nothing);
    socket.connected(Asker::Waiting);
    assert_eq!(socket.reading(), Reading::Packets);
    assert_eq!(connected().reading(), Reading::Packets);
}

#[test]
fn filled_when_no_filler_is_awaited_is_einval() {
    assert_eq!(decide(&mut bound_on_vhf(), Call::Filled { count: 1 }), refused(Errno::INVAL));
    assert_eq!(decide(&mut connected(), Call::Filled { count: 1 }), refused(Errno::INVAL));
    let mut socket = bound_on_vhf();
    decide(&mut socket, connect(to_n0call()));
    assert_eq!(decide(&mut socket, Call::Filled { count: 1 }), refused(Errno::INVAL));
}

#[test]
fn an_unbound_socket_has_no_connect_to_fill_to_interrupt_or_to_complete() {
    let mut socket = text();
    assert_eq!(decide(&mut socket, Call::Filled { count: 1 }), refused(Errno::INVAL));
    socket.interrupted();
    assert_eq!(socket.connected(Asker::Waiting), ConnectOutcome::Nothing);
    assert_eq!(socket.failed(Errno::TIMEDOUT, Asker::Waiting), ConnectOutcome::Nothing);
    assert_eq!(socket, text());
}

#[test]
fn a_connect_while_one_is_in_progress_is_einprogress() {
    let mut socket = bound_on_vhf();
    decide(&mut socket, connect(to_n0call()));
    assert_eq!(decide(&mut socket, connect(to_n0call())), refused(Errno::INPROGRESS));
    assert_eq!(decide(&mut socket, connect_nonblocking(to_n0call())), refused(Errno::INPROGRESS));
}

#[test]
fn a_connect_while_one_is_in_progress_looks_only_at_the_length_and_family_first() {
    let mut socket = bound_on_vhf();
    decide(&mut socket, connect(to_n0call()));
    let nine = sockaddr_ax25(N0CALL, 9, &[]);
    assert_eq!(decide(&mut socket, connect(nine)), refused(Errno::INPROGRESS));
    assert_eq!(decide(&mut socket, connect(short(N0CALL)[..15].to_vec())), refused(Errno::INVAL));
}

#[test]
fn a_connect_after_a_blocking_connect_connected_is_eisconn() {
    assert_eq!(decide(&mut connected(), connect(to_n0call())), refused(Errno::ISCONN));
}

#[test]
fn a_connect_carries_the_settings_each_option_set_gives() {
    let mut socket = bound_on_vhf();
    let options: [(i32, u32); 8] =
        [(7, 1), (1, 32), (2, 5), (5, 2), (4, 60), (3, 12), (9, 3), (10, 128)];
    for (name, value) in options {
        assert_eq!(decide(&mut socket, setsockopt(name, &int(value))), done(&[]), "{name}");
    }
    let settings = vec![
        Setting::Window(Bounded::new(32).unwrap()),
        t1_of(5),
        Setting::T2(Duration::from_secs(2)),
        Setting::T3(Some(Duration::from_secs(60))),
        Setting::N2(N2::new(12).unwrap()),
        Setting::Idle(Some(Duration::from_secs(180))),
        Setting::Version(Version::V2_2),
        Setting::Paclen(Bounded::new(128).unwrap()),
    ];
    assert_eq!(decide(&mut socket, connect(to_n0call())), placing(settings));
}

#[test]
fn an_option_set_again_carries_its_last_value_backoff_carries_none_and_pidincl_asks_for_every_pid()
{
    let mut socket = bound_on_vhf();
    decide(&mut socket, setsockopt(2, &int(5)));
    decide(&mut socket, setsockopt(9, &int(1)));
    decide(&mut socket, setsockopt(2, &int(20)));
    decide(&mut socket, setsockopt(9, &int(0)));
    decide(&mut socket, setsockopt(6, &int(2)));
    decide(&mut socket, setsockopt(8, &int(1)));
    let settings = vec![t1_of(20), Setting::Idle(None)];
    assert_eq!(decide(&mut socket, connect(to_n0call())), placing_every_pid(settings));
}

#[test]
fn settings_that_conflict_are_einval_at_connect() {
    let mut socket = bound_on_vhf();
    decide(&mut socket, setsockopt(2, &int(2)));
    decide(&mut socket, setsockopt(5, &int(3)));
    assert_eq!(decide(&mut socket, connect(to_n0call())), refused(Errno::INVAL));
    let mut socket = bound_on_vhf();
    decide(&mut socket, setsockopt(7, &int(1)));
    decide(&mut socket, setsockopt(1, &int(8)));
    decide(&mut socket, setsockopt(7, &int(0)));
    assert_eq!(decide(&mut socket, connect(to_n0call())), refused(Errno::INVAL));
}

#[test]
fn a_bind_that_finds_its_port_puts_the_options_back_to_their_defaults() {
    let mut socket = text();
    decide(&mut socket, setsockopt(2, &int(5)));
    decide(&mut socket, setsockopt(6, &int(2)));
    decide(&mut socket, setsockopt(8, &int(1)));
    socket.bound(Holding::Station(Hold { address: id("KZ2X-7"), on: Ports::One(vhf()) }));
    assert_eq!(decide(&mut socket, getsockopt(SOL_AX25_LEVEL, 2, 4)), done(&[10, 0, 0, 0]));
    assert_eq!(decide(&mut socket, getsockopt(SOL_AX25_LEVEL, 6, 4)), done(&[1, 0, 0, 0]));
    assert_eq!(decide(&mut socket, getsockopt(SOL_AX25_LEVEL, 8, 4)), done(&[1, 0, 0, 0]));
    assert_eq!(decide(&mut socket, connect(to_n0call())), placing_every_pid(Vec::new()));
}

#[test]
fn a_bind_on_every_port_keeps_the_options() {
    let mut socket = text();
    decide(&mut socket, setsockopt(2, &int(5)));
    socket.bound(Holding::Station(Hold { address: id("KZ2X-7"), on: Ports::Every }));
    assert_eq!(decide(&mut socket, getsockopt(SOL_AX25_LEVEL, 2, 4)), done(&[5, 0, 0, 0]));
}

#[test]
fn so_bindtodevice_puts_the_options_back_and_a_bind_after_it_keeps_them() {
    let mut socket = text();
    decide(&mut socket, setsockopt(2, &int(5)));
    decide(&mut socket, setsockopt(SO_BINDTODEVICE, b"ax0\0"));
    assert_eq!(decide(&mut socket, getsockopt(SOL_AX25_LEVEL, 2, 4)), done(&[10, 0, 0, 0]));
    decide(&mut socket, setsockopt(2, &int(7)));
    let Decision::Hold(held) = decide(&mut socket, bind(short(G4KLX))) else {
        panic!("bind after SO_BINDTODEVICE holds a name");
    };
    socket.bound(held);
    let options = vec![Setting::Pid(ClientPid::TEXT), t1_of(7)];
    let via = Path::new(vec![id("G4KLX")]).unwrap();
    let expected =
        Place { from: Origin::Held(from("G4KLX", "vhf")), dial: dial(via, "vhf", options) };
    assert_eq!(decide(&mut socket, connect(to_n0call())), Decision::Place(expected));
}

#[test]
fn so_bindtodevice_to_the_device_already_set_keeps_the_options() {
    let mut socket = text();
    decide(&mut socket, setsockopt(SO_BINDTODEVICE, b"ax0\0"));
    decide(&mut socket, setsockopt(2, &int(5)));
    decide(&mut socket, setsockopt(SO_BINDTODEVICE, b"ax0\0"));
    assert_eq!(decide(&mut socket, getsockopt(SOL_AX25_LEVEL, 2, 4)), done(&[5, 0, 0, 0]));
}

#[test]
fn getsockname_of_an_unbound_socket_is_a_call_of_zeros_and_its_device_or_the_null_address() {
    let mut socket = text();
    let expected = sockaddr_ax25([0; 7], 1, &[NULL]);
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&expected));
    decide(&mut socket, setsockopt(SO_BINDTODEVICE, b"ax0\0"));
    let expected = sockaddr_ax25([0; 7], 1, &[KZ2X_1_WRITTEN]);
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&expected));
}

#[test]
fn getsockname_is_the_address_bound_and_its_ports_address_or_the_null_address() {
    let expected = sockaddr_ax25(KZ2X_7_WRITTEN, 1, &[KZ2X_2_WRITTEN]);
    let mut on_hf = bound("KZ2X-7", Ports::One(hf()));
    assert_eq!(decide(&mut on_hf, Call::GetSockName), done(&expected));
    let expected = sockaddr_ax25(KZ2X_7_WRITTEN, 1, &[NULL]);
    let mut everywhere = bound("KZ2X-7", Ports::Every);
    assert_eq!(decide(&mut everywhere, Call::GetSockName), done(&expected));
}

#[test]
fn getpeername_is_enotconn_until_the_call_connects() {
    assert_eq!(decide(&mut text(), Call::GetPeerName), refused(Errno::NOTCONN));
    let mut socket = bound_on_vhf();
    assert_eq!(decide(&mut socket, Call::GetPeerName), refused(Errno::NOTCONN));
    decide(&mut socket, connect_nonblocking(to_n0call()));
    assert_eq!(decide(&mut socket, Call::GetPeerName), refused(Errno::NOTCONN));
    socket.connected(Asker::Waiting);
    let peer = to_n0call();
    assert_eq!(decide(&mut socket, Call::GetPeerName), done(&peer));
}

#[test]
fn each_option_set_reads_back_as_it_was_set() {
    let mut socket = text();
    let options: [(i32, u32); 10] =
        [(7, 1), (1, 32), (2, 5), (5, 2), (4, 60), (3, 12), (9, 3), (10, 128), (6, 2), (8, 1)];
    for (name, value) in options {
        decide(&mut socket, setsockopt(name, &int(value)));
        let read = decide(&mut socket, getsockopt(SOL_AX25_LEVEL, name, 4));
        assert_eq!(read, done(&int(value)), "{name}");
    }
}

#[test]
fn an_option_never_set_reads_as_the_kernels_default() {
    let cases: [(i32, &[u8]); 11] = [
        (1, &[2, 0, 0, 0]),
        (2, &[10, 0, 0, 0]),
        (3, &[10, 0, 0, 0]),
        (4, &[0x2c, 0x01, 0, 0]),
        (5, &[3, 0, 0, 0]),
        (6, &[1, 0, 0, 0]),
        (7, &[0, 0, 0, 0]),
        (8, &[0, 0, 0, 0]),
        (9, &[0, 0, 0, 0]),
        (10, &[0, 1, 0, 0]),
        (SO_BINDTODEVICE, b"\0"),
    ];
    let mut socket = text();
    for (name, octets) in cases {
        assert_eq!(decide(&mut socket, getsockopt(SOL_AX25_LEVEL, name, 16)), done(octets));
    }
}

#[test]
fn so_bindtodevice_reads_back_as_the_interfaces_name() {
    let mut socket = text();
    decide(&mut socket, setsockopt(SO_BINDTODEVICE, b"ax1\0"));
    assert_eq!(
        decide(&mut socket, getsockopt(SOL_AX25_LEVEL, SO_BINDTODEVICE, 16)),
        done(b"ax1\0")
    );
    let mut on_vhf = bound_on_vhf();
    assert_eq!(
        decide(&mut on_vhf, getsockopt(SOL_AX25_LEVEL, SO_BINDTODEVICE, 16)),
        done(b"ax0\0")
    );
}

#[test]
fn ax25_window_above_7_needs_extended_sequence_numbers() {
    let mut socket = text();
    assert_eq!(decide(&mut socket, setsockopt(1, &int(8))), refused(Errno::INVAL));
    decide(&mut socket, setsockopt(7, &int(1)));
    assert_eq!(decide(&mut socket, setsockopt(1, &int(8))), done(&[]));
}

#[test]
fn a_setting_of_a_circuit_set_on_a_connected_socket_is_also_changed_at_packetd() {
    let mut socket = connected();
    let decided = decide(&mut socket, setsockopt(2, &int(5)));
    let setting = t1_of(5);
    let reply = Reply::Done { result: 0, data: Vec::new() };
    assert_eq!(decided, Decision::ReplyAndChange { reply, setting });
    assert_eq!(decide(&mut socket, setsockopt(6, &int(0))), done(&[]));
    assert_eq!(decide(&mut socket, setsockopt(8, &int(1))), done(&[]));
}

#[test]
fn a_timer_of_any_length_is_accepted_and_reads_back_as_set() {
    let mut socket = text();
    for option in [AX25_T1, AX25_T2, AX25_T3, AX25_IDLE] {
        for value in [301, 86_401, u32::MAX] {
            assert_eq!(decide(&mut socket, setsockopt(option, &int(value))), done(&[]), "{option}");
            let read = decide(&mut socket, getsockopt(SOL_AX25_LEVEL, option, 4));
            assert_eq!(read, done(&int(value)), "{option}");
        }
    }
}

const fn t1_of(seconds: u64) -> Setting {
    Setting::T1(T1::new(Duration::from_secs(seconds)).unwrap())
}

const TIMERS_AND_WHAT_PACKETD_IS_GIVEN: [(i32, u32, Setting); 12] = [
    (AX25_T1, 299, t1_of(299)),
    (AX25_T1, 300, t1_of(300)),
    (AX25_T1, 301, t1_of(300)),
    (AX25_T2, 299, Setting::T2(Duration::from_secs(299))),
    (AX25_T2, 300, Setting::T2(Duration::from_secs(300))),
    (AX25_T2, 301, Setting::T2(Duration::from_secs(300))),
    (AX25_T3, 86_399, Setting::T3(Some(Duration::from_secs(86_399)))),
    (AX25_T3, 86_400, Setting::T3(Some(Duration::from_secs(86_400)))),
    (AX25_T3, 86_401, Setting::T3(Some(Duration::from_secs(86_400)))),
    (AX25_IDLE, 1_439, Setting::Idle(Some(Duration::from_secs(86_340)))),
    (AX25_IDLE, 1_440, Setting::Idle(Some(Duration::from_secs(86_400)))),
    (AX25_IDLE, 1_441, Setting::Idle(Some(Duration::from_secs(86_400)))),
];

#[test]
fn a_call_is_placed_and_answered_with_a_timer_no_longer_than_packetd_allows() {
    for (option, value, setting) in TIMERS_AND_WHAT_PACKETD_IS_GIVEN {
        let mut socket = bound_on_vhf();
        assert_eq!(decide(&mut socket, setsockopt(option, &int(value))), done(&[]));
        let placed = placing(vec![setting.clone()]);
        assert_eq!(decide(&mut socket, connect(to_n0call())), placed, "{option} {value}");
        let mut listener = bound_on_vhf();
        assert_eq!(decide(&mut listener, setsockopt(option, &int(value))), done(&[]));
        listener.bound(self::listener(Ports::One(vhf()), Iamdigi::Off, 5));
        let given = Settings::new(vec![Setting::Pid(ClientPid::TEXT), setting]).unwrap();
        assert_eq!(answered(&listener, "vhf").settings, given, "{option} {value}");
    }
}

#[test]
fn a_t2_longer_than_a_t1_that_are_both_over_five_minutes_are_equal_when_a_call_is_placed() {
    let mut socket = bound_on_vhf();
    assert_eq!(decide(&mut socket, setsockopt(AX25_T1, &int(350))), done(&[]));
    assert_eq!(decide(&mut socket, setsockopt(AX25_T2, &int(400))), done(&[]));
    let most = Duration::from_secs(300);
    let given = vec![t1_of(300), Setting::T2(most)];
    assert_eq!(decide(&mut socket, connect(to_n0call())), placing(given));
}

#[test]
fn a_live_circuit_is_given_a_timer_no_longer_than_packetd_allows() {
    let mut socket = connected();
    for (option, value, setting) in TIMERS_AND_WHAT_PACKETD_IS_GIVEN {
        let reply = Reply::Done { result: 0, data: Vec::new() };
        let changed = Decision::ReplyAndChange { reply, setting };
        let decided = decide(&mut socket, setsockopt(option, &int(value)));
        assert_eq!(decided, changed, "{option} {value}");
        let read = decide(&mut socket, getsockopt(SOL_AX25_LEVEL, option, 4));
        assert_eq!(read, done(&int(value)), "{option} {value}");
    }
}

#[test]
fn setsockopt_at_another_level_is_enoprotoopt() {
    for level in [SOL_SOCKET, 0, 6, 258] {
        let call = Call::SetSockOpt { level, name: 2, value: int(5).to_vec() };
        assert_eq!(decide(&mut text(), call), refused(Errno::NOPROTOOPT), "{level}");
    }
}

#[test]
fn setsockopt_carries_the_options_errno() {
    assert_eq!(decide(&mut text(), setsockopt(2, &int(0))), refused(Errno::INVAL));
    assert_eq!(decide(&mut text(), setsockopt(2, &[5, 0])), refused(Errno::INVAL));
    assert_eq!(decide(&mut text(), setsockopt(11, &int(1))), refused(Errno::NOPROTOOPT));
}

#[test]
fn so_bindtodevice_to_a_name_that_is_no_ax25_interface_is_enodev() {
    for name in [&b"ax2\0"[..], b"nr0\0", b"rose0\0", b"\0\0\0\0", b"\xff\xfe\xfd\0"] {
        let decided = decide(&mut text(), setsockopt(SO_BINDTODEVICE, name));
        assert_eq!(decided, refused(Errno::NODEV), "{name:?}");
    }
}

#[test]
fn so_bindtodevice_on_a_bound_or_connecting_socket_is_eaddrnotavail() {
    let mut socket = bound_on_vhf();
    let decided = decide(&mut socket, setsockopt(SO_BINDTODEVICE, b"ax1\0"));
    assert_eq!(decided, refused(Errno::ADDRNOTAVAIL));
    decide(&mut socket, connect(to_n0call()));
    let decided = decide(&mut socket, setsockopt(SO_BINDTODEVICE, b"nowhere\0"));
    assert_eq!(decided, refused(Errno::ADDRNOTAVAIL));
}

#[test]
fn getsockopt_at_sol_ax25_writes_what_room_it_is_given() {
    let mut socket = text();
    assert_eq!(decide(&mut socket, getsockopt(SOL_AX25_LEVEL, 10, 2)), done(&[0, 1]));
    assert_eq!(decide(&mut socket, getsockopt(SOL_AX25_LEVEL, 10, 0)), refused(Errno::FAULT));
    assert_eq!(decide(&mut socket, getsockopt(SOL_AX25_LEVEL, 99, 0)), refused(Errno::FAULT));
    assert_eq!(decide(&mut socket, getsockopt(SOL_AX25_LEVEL, 11, 4)), refused(Errno::NOPROTOOPT));
    assert_eq!(decide(&mut socket, getsockopt(SOL_AX25_LEVEL, 99, 4)), refused(Errno::NOPROTOOPT));
}

#[test]
fn getsockopt_at_sol_socket_answers_the_five_options_the_pair_cannot() {
    let mut socket = text();
    let cases: [(i32, [u8; 4]); 5] = [
        (SO_TYPE, [5, 0, 0, 0]),
        (SO_DOMAIN, [3, 0, 0, 0]),
        (SO_PROTOCOL, [0xf0, 0, 0, 0]),
        (SO_ACCEPTCONN, [0, 0, 0, 0]),
        (SO_ERROR, [0, 0, 0, 0]),
    ];
    for (name, octets) in cases {
        assert_eq!(decide(&mut socket, getsockopt(SOL_SOCKET, name, 4)), done(&octets), "{name}");
    }
    assert_eq!(
        decide(&mut socket, getsockopt(SOL_SOCKET, SO_RCVBUF, 4)),
        refused(Errno::NOPROTOOPT)
    );
}

#[test]
fn getsockopt_at_sol_socket_writes_at_most_an_int_and_refuses_a_negative_length() {
    let mut socket = text();
    assert_eq!(decide(&mut socket, getsockopt(SOL_SOCKET, SO_TYPE, 2)), done(&[5, 0]));
    assert_eq!(decide(&mut socket, getsockopt(SOL_SOCKET, SO_TYPE, 0)), done(&[]));
    assert_eq!(decide(&mut socket, getsockopt(SOL_SOCKET, SO_TYPE, 64)), done(&[5, 0, 0, 0]));
    let negative = getsockopt(SOL_SOCKET, SO_TYPE, 0x8000_0000);
    assert_eq!(decide(&mut socket, negative), refused(Errno::INVAL));
}

#[test]
fn so_error_with_a_negative_length_leaves_the_error() {
    let mut socket = bound_on_vhf();
    decide(&mut socket, connect_nonblocking(to_n0call()));
    decide(&mut socket, Call::Filled { count: 1 });
    socket.failed(Errno::NETUNREACH, Asker::Waiting);
    let negative = getsockopt(SOL_SOCKET, SO_ERROR, u32::MAX);
    assert_eq!(decide(&mut socket, negative), refused(Errno::INVAL));
    assert_eq!(so_error(&mut socket), done(&[101, 0, 0, 0]));
}

#[test]
fn getsockopt_at_another_level_is_enoprotoopt() {
    for level in [0, 6, 258] {
        assert_eq!(decide(&mut text(), getsockopt(level, 2, 4)), refused(Errno::NOPROTOOPT));
    }
}

#[test]
fn shutdown_is_eopnotsupp_and_an_ioctl_is_einval() {
    let mut socket = bound_on_vhf();
    assert_eq!(decide(&mut socket, Call::Shutdown { how: 2 }), refused(Errno::OPNOTSUPP));
    let ioctl = Call::Ioctl { request: 0x89e0, argument: Vec::new() };
    assert_eq!(decide(&mut socket, ioctl), refused(Errno::INVAL));
}

const MSG_DONTWAIT: i32 = 0x40;
const MSG_EOR: i32 = 0x80;
const MSG_NOSIGNAL: i32 = 0x4000;

fn send_to(flags: i32, address: Vec<u8>, payload: &[u8]) -> Call {
    Call::SendTo { flags, address, payload: payload.to_vec() }
}

fn writes(packet: &'static [u8], written: i64) -> Decision<Connection> {
    let reply = Reply::Done { result: written, data: Vec::new() };
    Decision::ReplyAndWrite { reply, packet: Bytes::from_static(packet) }
}

fn sent(written: i64) -> Decision<Connection> {
    Decision::Reply(Reply::Done { result: written, data: Vec::new() })
}

#[test]
fn sendto_the_peer_on_a_connected_socket_writes_on_the_circuit() {
    let mut socket = connected();
    assert_eq!(decide(&mut socket, send_to(0, to_n0call(), b"hello")), writes(b"hello", 5));
    let flags = MSG_DONTWAIT | MSG_EOR;
    assert_eq!(decide(&mut socket, send_to(flags, short(N0CALL), b"hi")), writes(b"hi", 2));
}

#[test]
fn sendto_the_peers_callsign_through_other_digipeaters_is_the_peer_as_the_kernel_compared() {
    let mut socket = connected();
    let elsewhere = sockaddr_ax25(N0CALL, 1, &[KZ2X_2]);
    assert_eq!(decide(&mut socket, send_to(0, elsewhere, b"hello")), writes(b"hello", 5));
}

#[test]
fn sendto_with_pidincl_writes_as_a_write_does() {
    let mut socket = connected();
    assert_eq!(decide(&mut socket, setsockopt(8, &int(1))), done(&[]));
    assert_eq!(decide(&mut socket, send_to(0, to_n0call(), b"\xf0hi")), writes(b"hi", 3));
    assert_eq!(decide(&mut socket, send_to(0, to_n0call(), b"\xcchi")), sent(3));
}

#[test]
fn sendto_another_address_is_eisconn() {
    let mut socket = connected();
    assert_eq!(decide(&mut socket, send_to(0, short(G4KLX), b"hi")), refused(Errno::ISCONN));
}

#[test]
fn sendto_on_a_socket_that_is_not_connected_is_eisconn_or_enotconn_to_the_address_called() {
    let mut socket = bound_on_vhf();
    assert_eq!(decide(&mut socket, send_to(0, to_n0call(), b"hi")), refused(Errno::ISCONN));
    let mut listener = listening(Ports::One(vhf()), 5);
    assert_eq!(decide(&mut listener, send_to(0, to_n0call(), b"hi")), refused(Errno::ISCONN));
    assert_eq!(decide(&mut socket, connect(to_n0call())), placing(Vec::new()));
    assert_eq!(decide(&mut socket, send_to(0, short(N0CALL), b"hi")), refused(Errno::NOTCONN));
    assert_eq!(decide(&mut socket, send_to(0, short(G4KLX), b"hi")), refused(Errno::ISCONN));
}

#[test]
fn sendto_refuses_as_the_kernel_did_before_it_looks_at_the_peer() {
    let mut connected = connected();
    let flags = send_to(MSG_NOSIGNAL, to_n0call(), b"hi");
    assert_eq!(decide(&mut connected, flags), refused(Errno::INVAL));
    let long = send_to(0, to_n0call(), &[b'x'; 257]);
    assert_eq!(decide(&mut connected, long), refused(Errno::MSGSIZE));
    let mut netrom = to_n0call();
    netrom[0] = 6;
    assert_eq!(decide(&mut connected, send_to(0, netrom, b"hi")), refused(Errno::INVAL));
    let nine = sockaddr_ax25(N0CALL, 9, &[G4KLX; 8]);
    assert_eq!(decide(&mut connected, send_to(0, nine, b"hi")), refused(Errno::INVAL));
    let unbound = send_to(0, vec![6, 0], &[b'x'; 300]);
    assert_eq!(decide(&mut text(), unbound), refused(Errno::ADDRNOTAVAIL));
    let mut everywhere = bound("KZ2X-7", Ports::Every);
    let decided = decide(&mut everywhere, send_to(0, to_n0call(), &[b'x'; 300]));
    assert_eq!(decided, refused(Errno::NETUNREACH));
}

#[test]
fn without_pidincl_packets_pass_as_they_are() {
    let socket = connected();
    let written = Bytes::from_static(b"\xcchi");
    assert_eq!(socket.written(written.clone()), Written::Send(written));
    assert_eq!(socket.received(Bytes::from_static(b"hi")), Bytes::from_static(b"hi"));
}

#[test]
fn with_pidincl_a_packet_written_loses_its_pid_and_is_dropped_under_another() {
    let mut socket = connected();
    decide(&mut socket, setsockopt(8, &int(1)));
    let sent = socket.written(Bytes::from_static(b"\xf0hi"));
    assert_eq!(sent, Written::Send(Bytes::from_static(b"hi")));
    assert_eq!(socket.written(Bytes::from_static(b"\xcchi")), Written::Dropped);
    assert_eq!(socket.written(Bytes::new()), Written::Dropped);
}

#[test]
fn with_pidincl_a_packet_received_gains_the_pid_in_front() {
    let mut socket = connected();
    decide(&mut socket, setsockopt(8, &int(1)));
    assert_eq!(socket.received(Bytes::from_static(b"hi")), Bytes::from_static(b"\xf0hi"));
    assert_eq!(socket.received(Bytes::new()), Bytes::from_static(b"\xf0"));
}

fn listener(on: Ports<Port>, iamdigi: Iamdigi, backlog: i32) -> Holding {
    let hold = Hold { address: id("KZ2X-7"), on };
    Holding::Listener { hold, iamdigi, backlog: Backlog::new(backlog) }
}

fn listens(on: Ports<Port>, backlog: i32) -> Decision<Connection> {
    Decision::HoldAndListen(listener(on, Iamdigi::Off, backlog))
}

fn listening(on: Ports<Port>, backlog: i32) -> Connection {
    let mut socket = bound("KZ2X-7", on.clone());
    assert_eq!(decide(&mut socket, listen(backlog)), listens(on.clone(), backlog));
    assert_eq!(
        socket.bound(listener(on, Iamdigi::Off, backlog)),
        Reply::Done { result: 0, data: Vec::new() }
    );
    socket
}

fn caller(port: &str) -> Caller {
    Caller {
        remote: id("N0CALL"),
        local: id("KZ2X-7"),
        via: Path::new(vec![id("G4KLX")]).unwrap(),
        link: Link {
            port: port.parse::<port::Name>().unwrap(),
            medium: Medium::Wire,
            bit_rate: 1200,
            largest_frame: 330,
        },
        version: Some(Version::V2_0),
        rides_link: false,
        pid: ClientPid::TEXT,
        behind: Path::DIRECT,
    }
}

fn decide_call(listener: &Connection, port: &str, waiting: u32) -> CallDecision<Connection> {
    listener.decide_call(&caller(port), waiting, &interfaces())
}

fn answered(listener: &Connection, port: &str) -> Answer<Connection> {
    let CallDecision::Answer(answer) = decide_call(listener, port, 0) else {
        panic!("the call was refused");
    };
    *answer
}

#[test]
fn listen_on_a_bound_socket_replies_0_and_the_socket_listens() {
    let mut socket = listening(Ports::One(vhf()), 5);
    assert_eq!(decide(&mut socket, getsockopt(SOL_SOCKET, SO_ACCEPTCONN, 4)), done(&[1, 0, 0, 0]));
}

#[test]
fn listen_after_a_nonblocking_connect_failed_and_its_filler_was_discarded_listens() {
    let mut socket = bound_on_vhf();
    decide(&mut socket, connect_nonblocking(to_n0call()));
    decide(&mut socket, Call::Filled { count: 2 });
    socket.failed(Errno::TIMEDOUT, Asker::Waiting);
    assert_eq!(decide(&mut socket, listen(5)), listens(Ports::One(vhf()), 5));
}

#[test]
fn listen_on_a_socket_unbound_connecting_connected_awaiting_filler_or_listening_is_eopnotsupp() {
    let mut connecting = bound_on_vhf();
    decide(&mut connecting, connect(to_n0call()));
    let mut refusing = bound_on_vhf();
    decide(&mut refusing, connect_nonblocking(to_n0call()));
    refusing.failed(Errno::CONNREFUSED, Asker::Waiting);
    let mut established = bound_on_vhf();
    decide(&mut established, connect_nonblocking(to_n0call()));
    established.connected(Asker::Waiting);
    let listener = listening(Ports::One(vhf()), 5);
    for mut socket in [text(), connecting, connected(), refusing, established, listener] {
        assert_eq!(decide(&mut socket, listen(5)), refused(Errno::OPNOTSUPP));
    }
}

#[test]
fn connect_on_a_listening_socket_is_eisconn() {
    let mut socket = listening(Ports::One(vhf()), 5);
    assert_eq!(decide(&mut socket, connect(to_n0call())), refused(Errno::ISCONN));
    assert_eq!(decide(&mut socket, connect_nonblocking(to_n0call())), refused(Errno::ISCONN));
}

#[test]
fn a_listening_socket_keeps_its_name_has_no_peer_and_is_not_read() {
    let mut socket = listening(Ports::One(vhf()), 5);
    let name = sockaddr_ax25(KZ2X_7_WRITTEN, 1, &[KZ2X_1_WRITTEN]);
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&name));
    assert_eq!(decide(&mut socket, Call::GetPeerName), refused(Errno::NOTCONN));
    assert_eq!(socket.reading(), Reading::Nothing);
}

#[test]
fn a_listening_socket_answers_calls_until_more_than_its_backlog_wait() {
    let listener = listening(Ports::One(vhf()), 1);
    assert!(matches!(decide_call(&listener, "vhf", 0), CallDecision::Answer(_)));
    assert!(matches!(decide_call(&listener, "vhf", 1), CallDecision::Answer(_)));
    assert_eq!(decide_call(&listener, "vhf", 2), CallDecision::Refuse);
}

#[test]
fn a_backlog_below_zero_is_4096() {
    let listener = listening(Ports::One(vhf()), -1);
    assert!(matches!(decide_call(&listener, "vhf", 4096), CallDecision::Answer(_)));
    assert_eq!(decide_call(&listener, "vhf", 4097), CallDecision::Refuse);
}

#[test]
fn a_call_that_rings_a_socket_not_listening_is_refused() {
    for socket in [text(), bound_on_vhf(), connected()] {
        assert_eq!(decide_call(&socket, "vhf", 0), CallDecision::Refuse);
    }
}

#[test]
fn a_call_that_arrives_on_a_port_no_interface_names_is_refused() {
    let listener = listening(Ports::Every, 5);
    assert_eq!(decide_call(&listener, "uhf", 0), CallDecision::Refuse);
}

#[test]
fn a_call_to_a_listener_whose_t2_is_longer_than_its_t1_is_refused() {
    let mut listener = bound_on_vhf();
    decide(&mut listener, setsockopt(2, &int(2)));
    decide(&mut listener, setsockopt(5, &int(3)));
    listener.bound(self::listener(Ports::One(vhf()), Iamdigi::Off, 5));
    assert_eq!(decide_call(&listener, "vhf", 0), CallDecision::Refuse);
}

#[test]
fn a_call_is_answered_by_a_socket_bound_to_the_address_called_on_its_port_and_connected_to_the_caller()
 {
    let listener = listening(Ports::Every, 5);
    let Answer { settings, mut socket, caller } = answered(&listener, "hf");
    assert_eq!(settings, Settings::new(vec![Setting::Pid(ClientPid::TEXT)]).unwrap());
    let name = sockaddr_ax25(KZ2X_7_WRITTEN, 1, &[KZ2X_2_WRITTEN]);
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&name));
    let peer = sockaddr_ax25(N0CALL_WRITTEN, 1, &[G4KLX_WRITTEN]);
    assert_eq!(decide(&mut socket, Call::GetPeerName), done(&peer));
    assert_eq!(caller, peer);
    assert_eq!(socket.reading(), Reading::Packets);
    assert_eq!(decide(&mut socket, connect(to_n0call())), refused(Errno::ISCONN));
    assert_eq!(decide(&mut socket, listen(5)), refused(Errno::OPNOTSUPP));
}

#[test]
fn an_accepted_socket_has_the_listeners_options_and_its_call_is_answered_with_all_but_two() {
    let mut listener = bound_on_vhf();
    let options: [(i32, u32); 10] =
        [(7, 1), (1, 32), (2, 5), (5, 2), (4, 60), (3, 12), (9, 3), (10, 128), (6, 2), (8, 1)];
    for (name, value) in options {
        assert_eq!(decide(&mut listener, setsockopt(name, &int(value))), done(&[]), "{name}");
    }
    listener.bound(self::listener(Ports::One(vhf()), Iamdigi::Off, 5));
    let Answer { settings, mut socket, .. } = answered(&listener, "vhf");
    let answered_with = vec![
        Setting::EveryPid(true),
        t1_of(5),
        Setting::T2(Duration::from_secs(2)),
        Setting::T3(Some(Duration::from_secs(60))),
        Setting::N2(N2::new(12).unwrap()),
        Setting::Idle(Some(Duration::from_secs(180))),
        Setting::Paclen(Bounded::new(128).unwrap()),
    ];
    assert_eq!(settings, Settings::new(answered_with).unwrap());
    for (name, value) in options {
        let read = decide(&mut socket, getsockopt(SOL_AX25_LEVEL, name, 4));
        assert_eq!(read, done(&int(value)), "{name}");
    }
    assert_eq!(socket.received(Bytes::from_static(b"hi")), Bytes::from_static(b"\xf0hi"));
}

#[test]
fn a_call_to_a_listener_of_another_pid_is_answered_under_that_pid() {
    let pid = ClientPid::try_from(0x06).unwrap();
    let mut listener = Connection::new(CircuitKind::Packet, pid);
    listener.bound(Holding::Listener {
        hold: Hold { address: id("KZ2X-7"), on: Ports::One(vhf()) },
        iamdigi: Iamdigi::Off,
        backlog: Backlog::new(5),
    });
    let Answer { settings, mut socket, .. } = answered(&listener, "vhf");
    assert_eq!(settings, Settings::new(vec![Setting::Pid(pid)]).unwrap());
    assert_eq!(decide(&mut socket, getsockopt(SOL_SOCKET, SO_PROTOCOL, 4)), done(&[6, 0, 0, 0]));
}

const SIOCAX25GETINFO: u64 = 0x89ed;
const SIOCAX25GETINFOOLD: u64 = 0x89e9;

const DEFAULTS_DISCONNECTED: [u8; 76] = [
    10, 0, 0, 0, 0, 0, 0, 0, 10, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0x2c, 1, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 2, 0, 0, 0,
];

const SET_DISCONNECTED: [u8; 76] = [
    12, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0x2c, 1, 0, 0, 0, 0,
    0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 200, 0, 0, 0, 6, 0, 0, 0,
];

const SET_AWAITING_CONNECTION: [u8; 52] = [
    12, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0x2c, 1, 0, 0, 0, 0,
    0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

const SET_CONNECTED: [u8; 76] = [
    12, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0x2c, 1, 0, 0, 0, 0,
    0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0, 5, 0, 0, 0, 3, 0, 0, 0, 2, 0,
    0, 0, 5, 0, 0, 0, 0x80, 0, 0, 0, 4, 0, 0, 0,
];

fn with_options_set(mut socket: Connection) -> Connection {
    for (name, value) in [(2, 5), (3, 12), (9, 2), (10, 200)] {
        assert_eq!(decide(&mut socket, setsockopt(name, &int(value))), done(&[]), "{name}");
    }
    socket
}

fn circuit_status() -> CircuitStatus<Ax25> {
    let link = Link {
        port: "vhf".parse::<port::Name>().unwrap(),
        medium: Medium::Wire,
        bit_rate: 1200,
        largest_frame: 330,
    };
    let effective = Effective {
        version: Some(Version::V2_0),
        modulus: None,
        window: 4,
        n1: 256,
        paclen: 128,
        pid: 0xf0,
        compression: false,
    };
    let established = Established {
        remote: id("N0CALL"),
        local: id("KZ2X-7"),
        via: Path::new(vec![id("G4KLX")]).unwrap(),
        effective,
        largest_packet: 128,
        link,
    };
    let sequence = SequenceNumbers { send: 5, receive: 3, acknowledged: 2 };
    let figures =
        Figures { unsent: 9, window: 3, unacknowledged: 3, sequence, ..Figures::default() };
    CircuitStatus {
        number: 8,
        circuit: None,
        inbound: false,
        attached: true,
        state: CircuitState::Connected,
        since: Default::default(),
        established,
        figures,
        call: None,
        ended: None,
        effective_packet_size: None,
    }
}

#[test]
fn siocax25getinfo_before_a_call_is_the_options_read_in_the_state_disconnected() {
    let mut listener = listening(Ports::One(vhf()), 5);
    for mut socket in [text(), bound_on_vhf(), listener.clone()] {
        let decided = decide(&mut socket, ioctl(SIOCAX25GETINFO, &[]));
        assert_eq!(decided, done(&DEFAULTS_DISCONNECTED));
    }
    let decided = decide(&mut listener, ioctl(SIOCAX25GETINFOOLD, &[]));
    assert_eq!(decided, done(&DEFAULTS_DISCONNECTED[..52]));
}

#[test]
fn siocax25getinfo_before_a_call_gives_the_window_and_paclen_the_socket_was_set_to() {
    let mut socket = with_options_set(bound_on_vhf());
    assert_eq!(decide(&mut socket, setsockopt(1, &int(6))), done(&[]));
    assert_eq!(decide(&mut socket, ioctl(SIOCAX25GETINFO, &[])), done(&SET_DISCONNECTED));
}

#[test]
fn siocax25getinfo_while_a_call_is_placed_is_the_options_set_in_the_state_awaiting_connection() {
    let mut socket = with_options_set(bound_on_vhf());
    decide(&mut socket, connect_nonblocking(to_n0call()));
    let decided = decide(&mut socket, ioctl(SIOCAX25GETINFOOLD, &[]));
    assert_eq!(decided, done(&SET_AWAITING_CONNECTION));
}

#[test]
fn siocax25getinfo_after_a_call_failed_is_the_state_disconnected_again() {
    let mut socket = bound_on_vhf();
    decide(&mut socket, connect_nonblocking(to_n0call()));
    socket.failed(Errno::TIMEDOUT, Asker::Waiting);
    let decided = decide(&mut socket, ioctl(SIOCAX25GETINFO, &[]));
    assert_eq!(decided, done(&DEFAULTS_DISCONNECTED));
}

#[test]
fn siocax25getinfo_on_a_connected_socket_asks_for_the_circuits_status_in_the_form_asked() {
    let mut socket = connected();
    let decided = decide(&mut socket, ioctl(SIOCAX25GETINFO, &[]));
    assert_eq!(decided, Decision::Ask(Ask::Status(InfoForm::Present)));
    let decided = decide(&mut socket, ioctl(SIOCAX25GETINFOOLD, &[]));
    assert_eq!(decided, Decision::Ask(Ask::Status(InfoForm::Deprecated)));
    let mut established = bound_on_vhf();
    decide(&mut established, connect_nonblocking(to_n0call()));
    established.connected(Asker::Waiting);
    let decided = decide(&mut established, ioctl(SIOCAX25GETINFO, &[]));
    assert_eq!(decided, Decision::Ask(Ask::Status(InfoForm::Present)));
}

#[test]
fn the_info_of_a_circuit_is_the_options_with_its_window_paclen_and_unsent_in_the_state_connected() {
    let mut socket = with_options_set(bound_on_vhf());
    decide(&mut socket, connect(to_n0call()));
    socket.connected(Asker::Waiting);
    let info = socket.circuit_info(InfoForm::Present, &circuit_status());
    assert_eq!(info, Reply::Done { result: 0, data: SET_CONNECTED.to_vec() });
    let info = socket.circuit_info(InfoForm::Deprecated, &circuit_status());
    assert_eq!(info, Reply::Done { result: 0, data: SET_CONNECTED[..52].to_vec() });
}

const TIMERS_RUNNING: CallStatus = CallStatus {
    t1_left: Some(Duration::from_millis(4200)),
    t2_left: Some(Duration::from_millis(1700)),
    t3_left: Some(Duration::from_millis(258_500)),
    idle_left: Some(Duration::from_secs(119)),
    tries: 4,
};

const SET_CONNECTED_TIMERS_RUNNING: [u8; 76] = [
    12, 0, 0, 0, 3, 0, 0, 0, 5, 0, 0, 0, 4, 0, 0, 0, 3, 0, 0, 0, 1, 0, 0, 0, 0x2c, 1, 0, 0, 2, 1,
    0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0, 5, 0, 0, 0, 3, 0, 0, 0, 2, 0,
    0, 0, 5, 0, 0, 0, 0x80, 0, 0, 0, 4, 0, 0, 0,
];

#[test]
fn the_info_of_a_circuit_has_the_time_left_of_its_timers_and_the_retries_from_its_status() {
    let mut socket = with_options_set(bound_on_vhf());
    decide(&mut socket, connect(to_n0call()));
    socket.connected(Asker::Waiting);
    let status = CircuitStatus { call: Some(TIMERS_RUNNING), ..circuit_status() };
    let info = socket.circuit_info(InfoForm::Present, &status);
    assert_eq!(info, Reply::Done { result: 0, data: SET_CONNECTED_TIMERS_RUNNING.to_vec() });
    let info = socket.circuit_info(InfoForm::Deprecated, &status);
    let deprecated = SET_CONNECTED_TIMERS_RUNNING[..52].to_vec();
    assert_eq!(info, Reply::Done { result: 0, data: deprecated });
}

#[test]
fn any_other_ioctl_on_an_ax25_socket_is_einval_in_every_state() {
    for mut socket in [text(), bound_on_vhf(), connected(), listening(Ports::Every, 5)] {
        for request in [0x89e0, 0x5411, 0x541b, 0x890d] {
            let decided = decide(&mut socket, ioctl(request, &[]));
            assert_eq!(decided, refused(Errno::INVAL), "{request:#x}");
        }
    }
}

const SIOCAX25GETUID: u64 = 0x89e0;
const SIOCAX25ADDUID: u64 = 0x89e1;
const SIOCAX25DELUID: u64 = 0x89e2;
const SIOCAX25NOUID: u64 = 0x89e3;

fn sixteen(call: [u8; 7]) -> Vec<u8> {
    [&[0x03, 0x00][..], &call, &[0, 0, 0, 0, 0, 0, 0]].concat()
}

fn ioctl_with(request: u64, argument: Vec<u8>) -> Call {
    Call::Ioctl { request, argument }
}

#[test]
fn siocax25getuid_in_every_state_asks_for_the_uid_associated_with_the_address_it_names() {
    for mut socket in [text(), bound_on_vhf(), connected(), listening(Ports::Every, 5)] {
        let decided = decide(&mut socket, ioctl_with(SIOCAX25GETUID, sixteen(N0CALL)));
        assert_eq!(decided, Decision::Ask(Ask::Uid(id("N0CALL"))));
        let decided = decide(&mut socket, ioctl_with(SIOCAX25GETUID, sixteen(KZ2X_7)));
        assert_eq!(decided, Decision::Ask(Ask::Uid(id("KZ2X-7"))));
    }
}

#[test]
fn siocax25adduid_siocax25deluid_and_siocax25nouid_are_eperm_to_a_user_without_the_privilege() {
    let mut socket = bound_on_vhf();
    for request in [SIOCAX25ADDUID, SIOCAX25DELUID, SIOCAX25NOUID] {
        for argument in [sixteen(KZ2X_7), Vec::new()] {
            let decided = decide(&mut socket, ioctl_with(request, argument));
            assert_eq!(decided, refused(Errno::PERM), "{request:#x}");
        }
    }
}

#[test]
fn siocax25adduid_siocax25deluid_and_siocax25nouid_in_every_state_ask_for_the_associations_changed()
{
    let mut added = sixteen(KZ2X_7);
    added[12..].copy_from_slice(&4000_u32.to_ne_bytes());
    let user = User { uid: Uid::from_raw(4000), id: id("KZ2X-7") };
    let cases = [
        (SIOCAX25ADDUID, added, associations::Change::Add(user)),
        (SIOCAX25DELUID, sixteen(KZ2X_7), associations::Change::Remove(id("KZ2X-7"))),
        (
            SIOCAX25NOUID,
            1_i64.to_ne_bytes().to_vec(),
            associations::Change::Policy(associations::Policy::Block),
        ),
    ];
    for mut socket in [text(), bound_on_vhf(), connected(), listening(Ports::Every, 5)] {
        for (request, argument, change) in cases.clone() {
            let decided = as_superuser(&mut socket, ioctl_with(request, argument));
            assert_eq!(decided, Decision::Ask(Ask::Associations(change)), "{request:#x}");
        }
    }
}

fn cookie() -> Cookie {
    Cookie::new(0x2a)
}

fn line_of(socket: &Connection, status: Option<&CircuitStatus<Ax25>>) -> Option<String> {
    let reported = status.map_or(Reported::Nothing, Reported::Status);
    let numbers = NeighborNumbers::default();
    socket.line(cookie(), Inode::new(4711), reported, &interfaces(), &numbers, at(0))
}

#[test]
fn an_unbound_ax25_socket_has_no_line() {
    assert_eq!(line_of(&text(), None), None);
}

#[test]
fn a_bound_or_listening_ax25_socket_has_its_address_on_its_interface_in_the_state_disconnected() {
    let expected =
        "000000000000002a ax0 KZ2X-7 * 0 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 4711\n";
    for socket in [bound_on_vhf(), listening(Ports::One(vhf()), 5)] {
        assert_eq!(line_of(&socket, None).as_deref(), Some(expected));
    }
}

#[test]
fn an_ax25_socket_bound_on_every_port_has_no_interface() {
    let expected =
        "000000000000002a ??? KZ2X-7 * 0 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 4711\n";
    assert_eq!(line_of(&listening(Ports::Every, 5), None).as_deref(), Some(expected));
}

#[test]
fn an_ax25_socket_placing_a_call_has_its_destination_and_options_in_the_state_awaiting_connection()
{
    let mut socket = with_options_set(bound_on_vhf());
    decide(&mut socket, connect_nonblocking(to_n0call()));
    let expected = "000000000000002a ax0 KZ2X-7 N0CALL-0,G4KLX-0 1 0 0 0 0 5 0 3 0 300 0 2 0 12 2 2 200 0 0 4711\n";
    assert_eq!(line_of(&socket, None).as_deref(), Some(expected));
}

#[test]
fn a_connected_ax25_socket_has_its_circuits_window_paclen_unsent_and_round_trip_from_its_status() {
    let mut socket = with_options_set(bound_on_vhf());
    decide(&mut socket, connect(to_n0call()));
    socket.connected(Asker::Waiting);
    let mut status = circuit_status();
    let expected = "000000000000002a ax0 KZ2X-7 N0CALL-0,G4KLX-0 3 5 3 2 0 5 0 3 0 300 0 2 0 12 2 4 128 9 0 4711\n";
    assert_eq!(line_of(&socket, Some(&status)).as_deref(), Some(expected));
    status.figures.round_trip = Some(Duration::from_millis(3500));
    let expected = "000000000000002a ax0 KZ2X-7 N0CALL-0,G4KLX-0 3 5 3 2 0 5 0 3 0 300 0 2 0 12 3 4 128 9 0 4711\n";
    assert_eq!(line_of(&socket, Some(&status)).as_deref(), Some(expected));
}

#[test]
fn a_connected_ax25_socket_has_the_time_left_of_its_circuits_timers_and_the_retries() {
    let mut socket = with_options_set(bound_on_vhf());
    decide(&mut socket, connect(to_n0call()));
    socket.connected(Asker::Waiting);
    let status = CircuitStatus { call: Some(TIMERS_RUNNING), ..circuit_status() };
    let expected = "000000000000002a ax0 KZ2X-7 N0CALL-0,G4KLX-0 3 5 3 2 4 5 1 3 258 300 1 2 3 12 2 4 128 9 0 4711\n";
    assert_eq!(line_of(&socket, Some(&status)).as_deref(), Some(expected));
}

#[test]
fn a_connected_ax25_socket_whose_status_packetd_did_not_give_has_its_options_in_the_state_connected()
 {
    let expected = "000000000000002a ax0 KZ2X-7 N0CALL-0,G4KLX-0 3 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 4711\n";
    assert_eq!(line_of(&connected(), None).as_deref(), Some(expected));
    let mut established = bound_on_vhf();
    decide(&mut established, connect_nonblocking(to_n0call()));
    established.connected(Asker::Waiting);
    assert_eq!(line_of(&established, None).as_deref(), Some(expected));
}

#[test]
fn an_ax25_socket_whose_call_failed_has_no_destination_in_the_state_disconnected() {
    let mut socket = bound_on_vhf();
    decide(&mut socket, connect_nonblocking(to_n0call()));
    socket.failed(Errno::TIMEDOUT, Asker::Waiting);
    let expected =
        "000000000000002a ax0 KZ2X-7 * 0 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 4711\n";
    assert_eq!(line_of(&socket, None).as_deref(), Some(expected));
}

#[test]
fn a_socket_made_for_a_call_that_arrived_is_connected_to_the_caller_on_the_port_it_arrived_on() {
    let listener = listening(Ports::Every, 5);
    let Answer { socket, .. } = answered(&listener, "hf");
    let expected = "000000000000002a ax1 KZ2X-7 N0CALL-0,G4KLX-0 3 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 4711\n";
    assert_eq!(line_of(&socket, None).as_deref(), Some(expected));
}

const SIOCADDRT: u64 = 0x890b;
const SIOCDELRT: u64 = 0x890c;
const SIOCAX25OPTRT: u64 = 0x89e7;

fn routes(port: [u8; 7], destination: [u8; 7], digipeaters: &[[u8; 7]]) -> Vec<u8> {
    let mut octets = [&port[..], &destination, &[digipeaters.len() as u8]].concat();
    octets.extend(digipeaters.iter().flatten());
    octets.resize(71, 0);
    octets
}

fn ip_mode(port: [u8; 7], mode: u8) -> Vec<u8> {
    [&port[..], &N0CALL, &[0, 0], &2_i32.to_le_bytes(), &i32::from(mode).to_le_bytes()].concat()
}

fn as_superuser(socket: &mut Connection, call: Call) -> Decision<Connection> {
    socket.decide(call, Association::AnyAddress, Privilege::Privileged, &interfaces())
}

fn vhf_name() -> port::Name {
    "vhf".parse().unwrap()
}

#[test]
fn siocaddrt_asks_packetd_to_add_the_neighbor_by_its_digipeaters_on_the_port_its_address_names() {
    for mut socket in [text(), bound_on_vhf(), connected(), listening(Ports::Every, 5)] {
        let added = ioctl_with(SIOCADDRT, routes(KZ2X_1, N0CALL, &[G4KLX]));
        let change = Change::AddAx25 {
            port: vhf_name(),
            address: id("N0CALL"),
            via: Path::new(vec![id("G4KLX")]).unwrap(),
        };
        assert_eq!(as_superuser(&mut socket, added), Decision::Ask(Ask::Route(change)));
    }
}

#[test]
fn siocdelrt_asks_packetd_to_remove_the_neighbor_and_a_neighbor_it_lacks_is_no_error() {
    let mut socket = text();
    let deleted = ioctl_with(SIOCDELRT, routes(KZ2X_2, N0CALL, &[]));
    let change =
        Change::RemoveAx25 { port: "hf".parse::<port::Name>().unwrap(), address: id("N0CALL") };
    assert_eq!(as_superuser(&mut socket, deleted), Decision::Ask(Ask::Route(change)));
}

#[test]
fn a_route_on_an_address_that_is_no_ax25_interfaces_is_einval() {
    for port in [KZ2X_7, N0CALL] {
        for request in [SIOCADDRT, SIOCDELRT] {
            let asked = ioctl_with(request, routes(port, N0CALL, &[]));
            assert_eq!(as_superuser(&mut text(), asked), refused(Errno::INVAL), "{request:#x}");
        }
        let option = ioctl_with(SIOCAX25OPTRT, ip_mode(port, b' '));
        assert_eq!(as_superuser(&mut text(), option), refused(Errno::INVAL));
    }
}

#[test]
fn siocax25optrt_takes_the_default_ip_mode_and_refuses_the_others_with_eopnotsupp() {
    let mut socket = text();
    let default = ioctl_with(SIOCAX25OPTRT, ip_mode(KZ2X_1, b' '));
    assert_eq!(as_superuser(&mut socket, default), done(&[]));
    for mode in *b"DV" {
        let given = ioctl_with(SIOCAX25OPTRT, ip_mode(KZ2X_1, mode));
        assert_eq!(as_superuser(&mut socket, given), refused(Errno::OPNOTSUPP), "{mode}");
    }
}

#[test]
fn the_routing_ioctls_from_a_user_other_than_the_superuser_and_lsockemuds_are_eperm() {
    for request in [SIOCADDRT, SIOCDELRT, SIOCAX25OPTRT] {
        for argument in [routes(KZ2X_1, N0CALL, &[]), Vec::new()] {
            let decided = decide(&mut bound_on_vhf(), ioctl_with(request, argument));
            assert_eq!(decided, refused(Errno::PERM), "{request:#x}");
        }
    }
}

const SIOCAX25CTLCON: u64 = 0x89e8;

fn ctl(port: [u8; 7], command: u32, argument: u64) -> Vec<u8> {
    let addresses = [&port[..], &KZ2X_7, &N0CALL, &[0; 3]].concat();
    let mut octets =
        [&addresses[..], &command.to_le_bytes(), &[0; 4], &argument.to_le_bytes()].concat();
    octets.push(1);
    octets.extend(G4KLX);
    octets.resize(104, 0);
    octets
}

fn control_of(source: &str, destination: &str, via: &[&str], action: Action) -> Control {
    Control {
        port: id("KZ2X-1"),
        source: id(source),
        destination: id(destination),
        digipeaters: Path::new(via.iter().map(|hop| id(hop)).collect()).unwrap(),
        action,
    }
}

fn kill_n0call() -> Control {
    control_of("KZ2X-7", "N0CALL", &["G4KLX"], Action::Kill)
}

#[test]
fn siocax25ctlcon_from_the_superuser_asks_the_table_for_the_circuit_it_names() {
    for mut socket in [text(), bound_on_vhf(), connected()] {
        let asked = ioctl_with(SIOCAX25CTLCON, ctl(KZ2X_1, 99, 0));
        assert_eq!(as_superuser(&mut socket, asked), Decision::Ask(Ask::Control(kill_n0call())));
    }
}

#[test]
fn siocax25ctlcon_on_a_port_that_is_no_ax25_interfaces_is_enodev() {
    let asked = ioctl_with(SIOCAX25CTLCON, ctl(KZ2X_7, 99, 0));
    assert_eq!(as_superuser(&mut text(), asked), refused(Errno::NODEV));
}

#[test]
fn siocax25ctlcon_from_a_user_other_than_the_superuser_and_lsockemuds_is_eperm() {
    for argument in [ctl(KZ2X_1, 99, 0), Vec::new()] {
        let asked = ioctl_with(SIOCAX25CTLCON, argument);
        assert_eq!(decide(&mut connected(), asked), refused(Errno::PERM));
    }
}

#[test]
fn a_connected_socket_is_killed_by_a_control_naming_its_port_addresses_and_digipeaters() {
    assert_eq!(connected().controlled(&kill_n0call(), at(100)), Controlled::Kill);
}

#[test]
fn a_control_naming_another_circuit_is_for_another_socket() {
    let others = [
        control_of("KZ2X-8", "N0CALL", &["G4KLX"], Action::Kill),
        control_of("KZ2X-7", "G4KLX", &["G4KLX"], Action::Kill),
        control_of("KZ2X-7", "N0CALL", &[], Action::Kill),
        control_of("KZ2X-7", "N0CALL", &["G4KLX", "RELAY"], Action::Kill),
        Control { port: id("KZ2X-2"), ..kill_n0call() },
    ];
    for control in others {
        assert_eq!(connected().controlled(&control, at(100)), Controlled::Elsewhere, "{control:?}");
    }
}

#[test]
fn a_socket_with_no_circuit_is_never_the_one_a_control_names() {
    let mut connecting = bound_on_vhf();
    decide(&mut connecting, connect_nonblocking(to_n0call()));
    for mut socket in [text(), bound_on_vhf(), connecting, listening(Ports::One(vhf()), 5)] {
        assert_eq!(socket.controlled(&kill_n0call(), at(100)), Controlled::Elsewhere);
    }
}

#[test]
fn a_control_that_sets_an_option_changes_the_circuit_and_the_socket_reads_it_back() {
    let mut socket = connected();
    let paclen = Action::Set { name: CircuitOptionName::Paclen, value: 128 };
    let control = control_of("KZ2X-7", "N0CALL", &["G4KLX"], paclen);
    let setting = Setting::Paclen(Bounded::new(128).unwrap());
    assert_eq!(socket.controlled(&control, at(100)), Controlled::Change(setting));
    let read = decide(&mut socket, getsockopt(SOL_AX25_LEVEL, 10, 4));
    assert_eq!(read, done(&int(128)));
}

#[test]
fn a_control_that_sets_a_timer_longer_than_packetd_allows_gives_packetd_its_longest() {
    let mut socket = connected();
    let t1 = Action::Set { name: CircuitOptionName::T1, value: 301 };
    let control = control_of("KZ2X-7", "N0CALL", &["G4KLX"], t1);
    let setting = t1_of(300);
    assert_eq!(socket.controlled(&control, at(100)), Controlled::Change(setting));
    let read = decide(&mut socket, getsockopt(SOL_AX25_LEVEL, AX25_T1, 4));
    assert_eq!(read, done(&int(301)));
}

#[test]
fn a_control_that_sets_an_option_out_of_the_kernels_bounds_is_einval() {
    let cases = [
        Action::Set { name: CircuitOptionName::Window, value: 8 },
        Action::Set { name: CircuitOptionName::T1, value: 0 },
        Action::Set { name: CircuitOptionName::N2, value: 32 },
        Action::Set { name: CircuitOptionName::Paclen, value: 15 },
    ];
    for action in cases {
        let control = control_of("KZ2X-7", "N0CALL", &["G4KLX"], action);
        assert_eq!(connected().controlled(&control, at(100)), Controlled::Refused(Errno::INVAL));
    }
}

fn at(nanoseconds: u64) -> Monotonic {
    Monotonic { nanoseconds }
}

fn ended_by(reason: Ended) -> packet::Closed<Ax25> {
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
fn an_empty_read_on_a_socket_that_never_connected_is_enotconn() {
    assert_eq!(text().empty_read(at(50)), failed_with(Errno::NOTCONN));
    assert_eq!(bound_on_vhf().empty_read(at(50)), failed_with(Errno::NOTCONN));
}

#[test]
fn after_an_orderly_disconnect_an_empty_read_is_enotconn_whenever_it_began() {
    let mut socket = connected();
    socket.ended(&ended_by(Ended::Disconnected), at(100));
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::NOTCONN));
    assert_eq!(socket.empty_read(at(150)), failed_with(Errno::NOTCONN));
    assert_eq!(so_error(&mut socket), done(&[0, 0, 0, 0]));
}

#[test]
fn a_read_waiting_when_the_circuit_timed_out_is_etimedout_once_and_then_enotconn() {
    let mut socket = connected();
    socket.ended(&ended_by(Ended::TimedOut), at(100));
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::TIMEDOUT));
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::NOTCONN));
    assert_eq!(so_error(&mut socket), done(&[0, 0, 0, 0]));
}

#[test]
fn a_read_begun_after_the_circuit_timed_out_is_enotconn_and_so_error_is_etimedout_once() {
    let mut socket = connected();
    socket.ended(&ended_by(Ended::TimedOut), at(100));
    assert_eq!(socket.empty_read(at(150)), failed_with(Errno::NOTCONN));
    assert_eq!(so_error(&mut socket), done(&int(110)));
    assert_eq!(so_error(&mut socket), done(&[0, 0, 0, 0]));
}

#[test]
fn a_read_waiting_when_the_far_end_reset_the_circuit_is_econnreset_once() {
    let mut socket = connected();
    socket.ended(&ended_by(Ended::Reset), at(100));
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::CONNRESET));
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::NOTCONN));
}

#[test]
fn a_read_waiting_when_another_socket_killed_the_circuit_is_enetreset_once() {
    let mut socket = connected();
    assert_eq!(socket.controlled(&kill_n0call(), at(100)), Controlled::Kill);
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::NETRESET));
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::NOTCONN));
}

#[test]
fn an_error_set_on_a_socket_is_so_error_once() {
    for mut socket in [text(), bound_on_vhf(), connected()] {
        assert_eq!(decide(&mut socket, set_error(libc::EINVAL)), done(&[]));
        assert_eq!(so_error(&mut socket), done(&int(22)));
        assert_eq!(so_error(&mut socket), done(&int(0)));
    }
}

#[test]
fn an_error_set_after_the_circuit_ended_is_given_once_to_a_read_already_waiting() {
    let mut socket = connected();
    socket.ended(&ended_by(Ended::Disconnected), at(100));
    assert_eq!(decide(&mut socket, set_error(libc::ETIMEDOUT)), done(&[]));
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::TIMEDOUT));
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::NOTCONN));
    assert_eq!(so_error(&mut socket), done(&int(0)));
}

#[test]
fn an_error_a_read_took_and_recvmmsg_set_again_is_left_by_a_later_read_for_so_error() {
    let mut socket = connected();
    socket.ended(&ended_by(Ended::TimedOut), at(100));
    assert_eq!(socket.empty_read(at(50)), failed_with(Errno::TIMEDOUT));
    assert_eq!(decide(&mut socket, set_error(libc::ETIMEDOUT)), done(&[]));
    assert_eq!(socket.empty_read(at(150)), failed_with(Errno::NOTCONN));
    assert_eq!(so_error(&mut socket), done(&int(110)));
    assert_eq!(so_error(&mut socket), done(&int(0)));
}

#[test]
fn an_error_set_on_a_socket_replaces_the_one_pending() {
    let mut socket = connected();
    socket.ended(&ended_by(Ended::TimedOut), at(100));
    assert_eq!(decide(&mut socket, set_error(libc::ENOTCONN)), done(&[]));
    assert_eq!(so_error(&mut socket), done(&int(107)));
    assert_eq!(so_error(&mut socket), done(&int(0)));
}

#[test]
fn a_number_that_is_no_errno_is_einval_and_leaves_the_error_pending() {
    let mut socket = connected();
    assert_eq!(decide(&mut socket, set_error(4095)), done(&[]));
    for errno in [0, -1, 4096, 65_646, i32::MIN, i32::MAX] {
        assert_eq!(decide(&mut socket, set_error(errno)), refused(Errno::INVAL), "{errno}");
    }
    assert_eq!(so_error(&mut socket), done(&int(4095)));
}

#[test]
fn a_socket_whose_circuit_has_ended_keeps_its_name_has_no_peer_and_takes_no_call_or_data() {
    let mut socket = connected();
    let named = decide(&mut socket, Call::GetSockName);
    socket.ended(&ended_by(Ended::Disconnected), at(100));
    assert_eq!(decide(&mut socket, Call::GetSockName), named);
    assert_eq!(decide(&mut socket, Call::GetPeerName), refused(Errno::NOTCONN));
    assert_eq!(decide(&mut socket, connect(to_n0call())), refused(Errno::NOTCONN));
    assert_eq!(decide(&mut socket, listen(5)), refused(Errno::OPNOTSUPP));
    assert_eq!(decide(&mut socket, send_to(0, to_n0call(), b"late")), refused(Errno::PIPE));
    assert_eq!(socket.reading(), Reading::Nothing);
    assert_eq!(socket.controlled(&kill_n0call(), at(200)), Controlled::Elsewhere);
}

mod digipeater;
mod every_pid;
mod stream;
