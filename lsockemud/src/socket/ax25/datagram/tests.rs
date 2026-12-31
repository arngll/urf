// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use rax25_wire::{Call, Reply};
use rustix::io::Errno;
use urf::ax25::wire::{ClientPid, Path, Received, Send, SendRaw};
use urf::monitor::{Frame, Hop};
use urf::station::testing::id;
use urf::{interface, port};
use urf_protocol::ax25::{ControlField, Pid, Poll, PollFinal, UnnumberedKind};

use super::*;
use crate::names::Take;
use crate::pair::{Cookie, Inode};
use crate::routes::Change;
use crate::socket::Privilege;
use crate::socket::ax25::{Hold, Port, Ports};
use crate::testing::addresses::{
    G4KLX, G4KLX_REPEATED_LAST, KZ2X_1, KZ2X_1_WRITTEN, KZ2X_7_WRITTEN, N0CALL, N0CALL_WRITTEN,
    NULL,
};
use crate::testing::calls::{connect, getsockopt, set_error};
use crate::testing::{interfaces, short_sockaddr_ax25 as short, sockaddr_ax25, to_n0call};

const N0CALL_HEARD_ALONE_AS_RESPONSE: [u8; 7] = [0x9c, 0x60, 0x86, 0x82, 0x98, 0x98, 0xe1];
const KZ2X_1_REPEATED: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0xe2];
const UNBOUND_NAME: [u8; 7] = [0; 7];

const SOL_SOCKET: i32 = 1;
const SOL_AX25: i32 = 257;
const SO_TYPE: i32 = 3;
const SO_ERROR: i32 = 4;
const SO_BINDTODEVICE: i32 = 25;
const SO_ACCEPTCONN: i32 = 30;
const SO_PROTOCOL: i32 = 38;
const SO_DOMAIN: i32 = 39;
const AX25_WINDOW: i32 = 1;
const AX25_PIDINCL: i32 = 8;
const MSG_DONTWAIT: i32 = 0x40;
const MSG_EOR: i32 = 0x80;
const MSG_NOSIGNAL: i32 = 0x4000;
const SIOCAX25GETINFO: u64 = 0x89ed;

const DEFAULTS_DISCONNECTED: [u8; 76] = [
    10, 0, 0, 0, 0, 0, 0, 0, 10, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0x2c, 1, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 2, 0, 0, 0,
];

fn dgram() -> Datagram {
    Datagram::new(Type::Dgram, 0xf0)
}

fn raw(pid: u8) -> Datagram {
    Datagram::new(Type::Raw, pid)
}

fn decide(socket: &mut Datagram, call: Call) -> Decision {
    socket.decide(call, Association::AnyAddress, Privilege::Unprivileged, &interfaces())
}

fn refused(errno: Errno) -> Decision {
    Decision::Reply(Reply::failed(errno))
}

fn done(data: &[u8]) -> Decision {
    Decision::Reply(Reply::Done { result: 0, data: data.to_vec() })
}

fn dropping_n0calls_first_octet() -> Neighbors {
    let errata = BTreeSet::from([Erratum::DropFirstDatagramOctet]);
    Neighbors(BTreeMap::from([(id("N0CALL"), errata)]))
}

fn vhf() -> Port {
    Port {
        interface: interface::Name::parse("ax0").unwrap(),
        name: "vhf".parse::<port::Name>().unwrap(),
        id: id("KZ2X-1"),
    }
}

fn bound(mut socket: Datagram, on: Ports<Port>) -> Datagram {
    let reply = socket.bound(Hold { address: id("KZ2X-7"), on });
    assert_eq!(reply, Reply::Done { result: 0, data: Vec::new() });
    socket
}

fn on_vhf(socket: Datagram) -> Datagram {
    bound(socket, Ports::One(vhf()))
}

fn connected(socket: Datagram) -> Datagram {
    let mut socket = on_vhf(socket);
    assert_eq!(decide(&mut socket, connect(to_n0call())), done(&[]));
    socket
}

fn with_pidincl(mut socket: Datagram) -> Datagram {
    assert_eq!(decide(&mut socket, setsockopt(AX25_PIDINCL, 1)), done(&[]));
    socket
}

fn setsockopt(name: i32, value: u32) -> Call {
    Call::SetSockOpt { level: SOL_AX25, name, value: value.to_le_bytes().to_vec() }
}

fn send_to(flags: i32, address: Vec<u8>, payload: &[u8]) -> Call {
    Call::SendTo { flags, address, payload: payload.to_vec() }
}

fn packet(pid: ClientPid, info: &'static [u8]) -> Unconnected {
    Unconnected::Packet(Send {
        port: "vhf".parse::<port::Name>().unwrap(),
        source: id("KZ2X-7"),
        destination: id("N0CALL"),
        via: Path::new(vec![id("G4KLX")]).unwrap(),
        pid,
        info: Bytes::from_static(info),
        mode: None,
    })
}

fn sending(datagram: Unconnected, written: i64) -> Decision {
    Decision::Send { datagram, written }
}

fn received(destination: &str, port: &str, pid: u8, info: &'static [u8]) -> Received {
    Received {
        port: port.parse::<port::Name>().unwrap(),
        at: jiff::Timestamp::UNIX_EPOCH,
        source: id("N0CALL"),
        destination: id(destination),
        via: vec![Hop { id: id("G4KLX"), repeated: true }],
        pid,
        command: true,
        poll: false,
        info: Bytes::from_static(info),
        reception: None,
    }
}

fn text_to_kz2x_1(info: &'static [u8]) -> Received {
    received("KZ2X-1", "vhf", 0xf0, info)
}

fn heard_from_n0call_via_g4klx() -> [u8; 72] {
    sockaddr_ax25(N0CALL_WRITTEN, 1, &[G4KLX_REPEATED_LAST]).try_into().unwrap()
}

fn delivery(datagram: &'static [u8]) -> Delivery {
    Delivery { datagram: Bytes::from_static(datagram), address: heard_from_n0call_via_g4klx() }
}

#[test]
fn a_datagram_or_raw_socket_binds_as_a_seqpacket_socket_does() {
    for mut socket in [dgram(), raw(0xcc)] {
        let decided = decide(&mut socket, Call::Bind { address: short(KZ2X_1) });
        assert_eq!(decided, Decision::Hold(Hold { address: id("KZ2X-1"), on: Ports::One(vhf()) }));
        let everywhere = sockaddr_ax25(N0CALL, 1, &[NULL]);
        let decided = decide(&mut socket, Call::Bind { address: everywhere });
        assert_eq!(decided, Decision::Hold(Hold { address: id("N0CALL"), on: Ports::Every }));
        let decided = decide(&mut socket, Call::Bind { address: short(G4KLX) });
        assert_eq!(decided, refused(Errno::ADDRNOTAVAIL));
    }
}

#[test]
fn bind_for_a_user_the_policy_refuses_is_eacces() {
    let bind = Call::Bind { address: short(KZ2X_1) };
    let decided =
        dgram().decide(bind, Association::Refused, Privilege::Unprivileged, &interfaces());
    assert_eq!(decided, refused(Errno::ACCESS));
}

#[test]
fn bind_holds_the_users_association() {
    let bind = Call::Bind { address: short(KZ2X_1) };
    let association = Association::Address(id("KZ2X-3"));
    let decided = dgram().decide(bind, association, Privilege::Unprivileged, &interfaces());
    assert_eq!(decided, Decision::Hold(Hold { address: id("KZ2X-3"), on: Ports::One(vhf()) }));
}

#[test]
fn a_second_bind_is_einval() {
    let mut socket = on_vhf(dgram());
    assert_eq!(decide(&mut socket, Call::Bind { address: short(KZ2X_1) }), refused(Errno::INVAL));
}

#[test]
fn getsockname_is_the_address_bound_and_its_ports_address() {
    let mut socket = dgram();
    let unbound = sockaddr_ax25(UNBOUND_NAME, 1, &[NULL]);
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&unbound));
    let mut socket = on_vhf(socket);
    let name = sockaddr_ax25(KZ2X_7_WRITTEN, 1, &[KZ2X_1_WRITTEN]);
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&name));
}

#[test]
fn connect_sets_the_peer_at_once_without_a_call() {
    let mut socket = connected(dgram());
    let peer = to_n0call();
    assert_eq!(decide(&mut socket, Call::GetPeerName), done(&peer));
}

#[test]
fn connect_again_replaces_the_peer() {
    let mut socket = connected(raw(0xf0));
    assert_eq!(decide(&mut socket, connect(short(G4KLX))), done(&[]));
    let peer = sockaddr_ax25(G4KLX, 0, &[]);
    assert_eq!(decide(&mut socket, Call::GetPeerName), done(&peer));
}

#[test]
fn getpeername_is_the_octets_connect_was_given_marks_included_and_the_frames_go_out_unmarked() {
    let mut given = sockaddr_ax25(N0CALL_WRITTEN, 1, &[G4KLX_REPEATED_LAST, KZ2X_1]);
    let mut peer = given.clone();
    peer[23..].fill(0);
    let mut socket = on_vhf(dgram());
    assert_eq!(decide(&mut socket, connect(given.clone())), done(&[]));
    assert_eq!(decide(&mut socket, Call::GetPeerName), done(&peer));
    let sent = socket.written(Bytes::from_static(b"hello"), &interfaces());
    assert_eq!(sent, Ok(packet(ClientPid::TEXT, b"hello")));
    given.truncate(58);
    assert_eq!(decide(&mut socket, connect(given)), done(&[]));
    assert_eq!(decide(&mut socket, Call::GetPeerName), done(&peer));
}

#[test]
fn getpeername_before_connect_is_enotconn() {
    assert_eq!(decide(&mut on_vhf(dgram()), Call::GetPeerName), refused(Errno::NOTCONN));
    assert_eq!(decide(&mut dgram(), Call::GetPeerName), refused(Errno::NOTCONN));
}

#[test]
fn connect_on_an_unbound_socket_is_einval() {
    assert_eq!(decide(&mut dgram(), connect(to_n0call())), refused(Errno::INVAL));
}

#[test]
fn connect_on_a_socket_bound_on_every_port_is_ehostunreach() {
    let mut socket = bound(dgram(), Ports::Every);
    assert_eq!(decide(&mut socket, connect(to_n0call())), refused(Errno::HOSTUNREACH));
}

#[test]
fn connect_through_the_null_address_is_einval() {
    let mut socket = on_vhf(dgram());
    let through_null = sockaddr_ax25(N0CALL, 1, &[NULL]);
    assert_eq!(decide(&mut socket, connect(through_null)), refused(Errno::INVAL));
}

#[test]
fn a_connect_refused_for_its_digipeaters_leaves_the_socket_unconnected() {
    let mut socket = connected(dgram());
    let nine = sockaddr_ax25(N0CALL, 9, &[G4KLX; 8]);
    assert_eq!(decide(&mut socket, connect(nine)), refused(Errno::INVAL));
    assert_eq!(decide(&mut socket, Call::GetPeerName), refused(Errno::NOTCONN));
}

#[test]
fn a_connect_refused_for_its_length_or_family_leaves_the_peer() {
    let mut socket = connected(dgram());
    assert_eq!(decide(&mut socket, connect(short(N0CALL)[..15].to_vec())), refused(Errno::INVAL));
    let mut netrom = short(G4KLX);
    netrom[0] = 6;
    assert_eq!(decide(&mut socket, connect(netrom)), refused(Errno::INVAL));
    let peer = to_n0call();
    assert_eq!(decide(&mut socket, Call::GetPeerName), done(&peer));
}

#[test]
fn sendto_sends_one_unconnected_packet_from_the_bound_address_on_its_port_under_its_pid() {
    let mut socket = on_vhf(dgram());
    let decided = decide(&mut socket, send_to(0, to_n0call(), b"hello"));
    assert_eq!(decided, sending(packet(ClientPid::TEXT, b"hello"), 5));
}

#[test]
fn sendto_on_a_raw_socket_sends_under_the_raw_sockets_protocol() {
    let mut socket = on_vhf(raw(0xcc));
    let decided = decide(&mut socket, send_to(0, to_n0call(), b"ip"));
    assert_eq!(decided, sending(packet(ClientPid::IP, b"ip"), 2));
}

#[test]
fn sendto_takes_msg_dontwait_and_msg_eor_and_no_other_flag() {
    let mut socket = on_vhf(dgram());
    let decided = decide(&mut socket, send_to(MSG_DONTWAIT | MSG_EOR, to_n0call(), b"hello"));
    assert_eq!(decided, sending(packet(ClientPid::TEXT, b"hello"), 5));
    let decided = decide(&mut socket, send_to(MSG_NOSIGNAL, to_n0call(), b"hello"));
    assert_eq!(decided, refused(Errno::INVAL));
}

#[test]
fn with_pidincl_the_first_octet_sent_is_the_pid() {
    let mut socket = with_pidincl(on_vhf(dgram()));
    let decided = decide(&mut socket, send_to(0, to_n0call(), b"\xcchi"));
    assert_eq!(decided, sending(packet(ClientPid::IP, b"hi"), 3));
    let decided = decide(&mut socket, send_to(0, to_n0call(), b""));
    assert_eq!(decided, refused(Errno::INVAL));
}

#[test]
fn a_datagram_under_a_pid_packetd_keeps_for_itself_is_sent_as_a_raw_ui_frame() {
    let mut socket = on_vhf(Datagram::new(Type::Dgram, 0xcf));
    let frame = Frame {
        src: id("KZ2X-7"),
        dst: id("N0CALL"),
        via: vec![Hop { id: id("G4KLX"), repeated: false }],
        control: ControlField::U {
            kind: UnnumberedKind::Ui,
            poll_final: PollFinal::Poll(Poll::NoPoll),
        },
        pid: Some(Pid::from(0xcf)),
        info: Bytes::from_static(b"nodes"),
    };
    let raw = SendRaw { port: "vhf".parse::<port::Name>().unwrap(), frame, mode: None };
    let decided = decide(&mut socket, send_to(0, to_n0call(), b"nodes"));
    assert_eq!(decided, sending(Unconnected::Raw(raw), 5));
}

#[test]
fn sendto_on_an_unbound_socket_is_eaddrnotavail_before_anything_but_its_flags() {
    let mut socket = dgram();
    let long = [0; 300];
    assert_eq!(decide(&mut socket, send_to(0, vec![6, 0], &long)), refused(Errno::ADDRNOTAVAIL));
    assert_eq!(decide(&mut socket, send_to(MSG_NOSIGNAL, to_n0call(), b"")), refused(Errno::INVAL));
}

#[test]
fn sendto_on_a_socket_bound_on_every_port_is_enetunreach() {
    let mut socket = bound(dgram(), Ports::Every);
    let decided = decide(&mut socket, send_to(0, to_n0call(), b"hello"));
    assert_eq!(decided, refused(Errno::NETUNREACH));
}

#[test]
fn sendto_longer_than_the_interfaces_mtu_is_emsgsize() {
    let mut socket = on_vhf(dgram());
    let decided = decide(&mut socket, send_to(0, to_n0call(), &[b'x'; 257]));
    assert_eq!(decided, refused(Errno::MSGSIZE));
    let Decision::Send { written, .. } = decide(&mut socket, send_to(0, to_n0call(), &[b'x'; 256]))
    else {
        panic!("256 octets are not sent");
    };
    assert_eq!(written, 256);
}

#[test]
fn sendto_is_bounded_by_the_mtu_of_the_sockets_interface_as_last_set() {
    const OCTETS: &[u8] = &[b'x'; 301];
    let mut interfaces = interfaces();
    let ax0 = interfaces.by_name("ax0").unwrap().index;
    let ax1 = interfaces.by_name("ax1").unwrap().index;
    interfaces.set_mtu(ax1, 10);
    let mut socket = on_vhf(dgram());
    for mtu in [128, 300] {
        interfaces.set_mtu(ax0, mtu);
        let mut sent = |length| {
            let call = send_to(0, to_n0call(), &OCTETS[..length]);
            socket.decide(call, Association::AnyAddress, Privilege::Unprivileged, &interfaces)
        };
        assert_eq!(sent(mtu as usize + 1), refused(Errno::MSGSIZE));
        let longest = &OCTETS[..mtu as usize];
        assert_eq!(sent(mtu as usize), sending(packet(ClientPid::TEXT, longest), i64::from(mtu)));
    }
}

#[test]
fn sendto_an_address_of_another_family_length_or_digipeater_count_is_einval() {
    let mut socket = on_vhf(dgram());
    let mut netrom = to_n0call();
    netrom[0] = 6;
    let six_slots_for_seven = sockaddr_ax25(N0CALL, 7, &[G4KLX; 7])[..58].to_vec();
    let refused_addresses = [
        netrom,
        to_n0call()[..17].to_vec(),
        sockaddr_ax25(N0CALL, 9, &[G4KLX; 8]),
        sockaddr_ax25(N0CALL, -1, &[]),
        six_slots_for_seven,
        sockaddr_ax25(N0CALL, 1, &[NULL]),
    ];
    for address in refused_addresses {
        let decided = decide(&mut socket, send_to(0, address.clone(), b"hello"));
        assert_eq!(decided, refused(Errno::INVAL), "{address:02x?}");
    }
}

#[test]
fn a_write_on_a_connected_socket_is_sent_to_the_peer() {
    let socket = connected(dgram());
    assert_eq!(
        socket.written(Bytes::from_static(b"hello"), &interfaces()),
        Ok(packet(ClientPid::TEXT, b"hello"))
    );
}

#[test]
fn a_write_on_a_socket_not_connected_is_not_sent() {
    assert_eq!(
        on_vhf(dgram()).written(Bytes::from_static(b"hi"), &interfaces()),
        Err(Errno::NOTCONN)
    );
    assert_eq!(dgram().written(Bytes::from_static(b"hi"), &interfaces()), Err(Errno::ADDRNOTAVAIL));
}

#[test]
fn the_options_at_sol_ax25_are_taken_and_read_back() {
    let mut socket = dgram();
    assert_eq!(decide(&mut socket, getsockopt(SOL_AX25, AX25_PIDINCL, 4)), done(&[0, 0, 0, 0]));
    let mut socket = with_pidincl(socket);
    assert_eq!(decide(&mut socket, getsockopt(SOL_AX25, AX25_PIDINCL, 4)), done(&[1, 0, 0, 0]));
    assert_eq!(decide(&mut socket, setsockopt(AX25_WINDOW, 5)), done(&[]));
    assert_eq!(decide(&mut socket, getsockopt(SOL_AX25, AX25_WINDOW, 4)), done(&[5, 0, 0, 0]));
    let device =
        Call::SetSockOpt { level: SOL_AX25, name: SO_BINDTODEVICE, value: b"ax0\0".to_vec() };
    assert_eq!(decide(&mut socket, device), done(&[]));
    assert_eq!(decide(&mut socket, getsockopt(SOL_AX25, SO_BINDTODEVICE, 4)), done(b"ax0\0"));
}

#[test]
fn the_forwarded_options_at_sol_socket_are_the_sockets_type_family_and_protocol() {
    let cases = [
        (
            dgram(),
            [(SO_TYPE, 2), (SO_DOMAIN, 3), (SO_PROTOCOL, 0xf0), (SO_ACCEPTCONN, 0), (SO_ERROR, 0)],
        ),
        (
            raw(0xcc),
            [(SO_TYPE, 3), (SO_DOMAIN, 3), (SO_PROTOCOL, 0xcc), (SO_ACCEPTCONN, 0), (SO_ERROR, 0)],
        ),
    ];
    for (mut socket, options) in cases {
        for (name, value) in options {
            let decided = decide(&mut socket, getsockopt(SOL_SOCKET, name, 4));
            assert_eq!(decided, done(&i32::to_le_bytes(value)), "{name}");
        }
    }
}

#[test]
fn an_error_set_on_a_datagram_or_raw_socket_is_so_error_once() {
    for mut socket in [dgram(), raw(0xcc)] {
        assert_eq!(decide(&mut socket, set_error(libc::EINTR)), done(&[]));
        let so_error = getsockopt(SOL_SOCKET, SO_ERROR, 4);
        assert_eq!(decide(&mut socket, so_error.clone()), done(&[4, 0, 0, 0]));
        assert_eq!(decide(&mut socket, so_error), done(&[0, 0, 0, 0]));
        assert_eq!(decide(&mut socket, set_error(0)), refused(Errno::INVAL));
    }
}

#[test]
fn siocax25getinfo_is_the_options_read_in_the_state_disconnected() {
    let ioctl = |request| Call::Ioctl { request, argument: Vec::new() };
    for mut socket in [dgram(), connected(raw(0xf0))] {
        assert_eq!(decide(&mut socket, ioctl(SIOCAX25GETINFO)), done(&DEFAULTS_DISCONNECTED));
        assert_eq!(decide(&mut socket, ioctl(0x89e0)), refused(Errno::INVAL));
    }
}

#[test]
fn listen_and_shutdown_are_eopnotsupp_and_filled_is_einval() {
    let mut socket = on_vhf(dgram());
    assert_eq!(decide(&mut socket, Call::Listen { backlog: 5 }), refused(Errno::OPNOTSUPP));
    assert_eq!(decide(&mut socket, Call::Shutdown { how: 2 }), refused(Errno::OPNOTSUPP));
    assert_eq!(decide(&mut socket, Call::Filled { count: 3 }), refused(Errno::INVAL));
}

#[test]
fn a_raw_socket_receives_under_its_protocol_and_a_datagram_socket_from_its_peer() {
    assert_eq!(on_vhf(raw(0xcc)).filter(), Filter::Raw { pid: 0xcc });
    assert_eq!(on_vhf(dgram()).filter(), Filter::Dgram { peer: None });
    assert_eq!(connected(dgram()).filter(), Filter::Dgram { peer: Some(id("N0CALL")) });
}

#[test]
fn every_raw_socket_of_the_frames_pid_takes_a_copy() {
    let text = text_to_kz2x_1(b"hi");
    assert_eq!(Filter::Raw { pid: 0xf0 }.takes(&text), Take::Copy);
    assert_eq!(Filter::Raw { pid: 0xcc }.takes(&text), Take::Nothing);
}

#[test]
fn a_text_frame_is_taken_by_the_newest_datagram_socket_connected_to_its_source() {
    let from_n0call = Filter::Dgram { peer: Some(id("N0CALL")) };
    assert_eq!(from_n0call.takes(&text_to_kz2x_1(b"hi")), Take::Newest);
    let from_g4klx = Filter::Dgram { peer: Some(id("G4KLX")) };
    assert_eq!(from_g4klx.takes(&text_to_kz2x_1(b"hi")), Take::Nothing);
    assert_eq!(Filter::Dgram { peer: None }.takes(&text_to_kz2x_1(b"hi")), Take::Nothing);
    assert_eq!(from_n0call.takes(&received("KZ2X-1", "vhf", 0xcc, b"ip")), Take::Nothing);
}

#[test]
fn a_raw_socket_reads_the_pid_and_the_information() {
    let socket = on_vhf(raw(0xf0));
    assert_eq!(
        socket.delivery(&text_to_kz2x_1(b"hi"), &interfaces(), &Neighbors::default()),
        Some(delivery(b"\xf0hi"))
    );
}

#[test]
fn a_raw_socket_with_pidincl_reads_the_control_field_the_pid_and_the_information() {
    let socket = with_pidincl(on_vhf(raw(0xf0)));
    assert_eq!(
        socket.delivery(&text_to_kz2x_1(b"hi"), &interfaces(), &Neighbors::default()),
        Some(delivery(b"\x03\xf0hi"))
    );
    let polled = Received { poll: true, ..text_to_kz2x_1(b"hi") };
    assert_eq!(
        socket.delivery(&polled, &interfaces(), &Neighbors::default()),
        Some(delivery(b"\x13\xf0hi"))
    );
}

#[test]
fn a_datagram_socket_reads_the_whole_information_field() {
    let socket = connected(dgram());
    let hello = text_to_kz2x_1(b"hello");
    assert_eq!(
        socket.delivery(&hello, &interfaces(), &Neighbors::default()),
        Some(delivery(b"hello"))
    );
}

#[test]
fn a_datagram_socket_reads_a_frame_from_a_neighbor_with_drop_first_datagram_octet_without_it() {
    let socket = connected(dgram());
    let hello = text_to_kz2x_1(b"hello");
    assert_eq!(
        socket.delivery(&hello, &interfaces(), &dropping_n0calls_first_octet()),
        Some(delivery(b"ello"))
    );
    let empty = text_to_kz2x_1(b"");
    assert_eq!(
        socket.delivery(&empty, &interfaces(), &dropping_n0calls_first_octet()),
        Some(delivery(b""))
    );
}

#[test]
fn a_neighbors_option_is_for_its_whole_address() {
    let socket = connected(dgram());
    let hello = Received { source: id("N0CALL-5"), ..text_to_kz2x_1(b"hello") };
    let read = socket.delivery(&hello, &interfaces(), &dropping_n0calls_first_octet()).unwrap();
    assert_eq!(read.datagram, Bytes::from_static(b"hello"));
}

#[test]
fn with_pidincl_a_datagram_socket_reads_a_frame_from_such_a_neighbor_without_its_pid() {
    let socket = with_pidincl(connected(dgram()));
    let hello = text_to_kz2x_1(b"hello");
    assert_eq!(
        socket.delivery(&hello, &interfaces(), &dropping_n0calls_first_octet()),
        Some(delivery(b"hello"))
    );
    let empty = text_to_kz2x_1(b"");
    assert_eq!(
        socket.delivery(&empty, &interfaces(), &dropping_n0calls_first_octet()),
        Some(delivery(b""))
    );
}

#[test]
fn a_raw_socket_reads_a_frame_from_such_a_neighbor_whole() {
    let socket = on_vhf(raw(0xf0));
    let hi = text_to_kz2x_1(b"hi");
    assert_eq!(
        socket.delivery(&hi, &interfaces(), &dropping_n0calls_first_octet()),
        Some(delivery(b"\xf0hi"))
    );
}

#[test]
fn a_datagram_socket_with_pidincl_reads_the_pid_and_then_the_information() {
    let socket = with_pidincl(connected(dgram()));
    assert_eq!(
        socket.delivery(&text_to_kz2x_1(b"hello"), &interfaces(), &Neighbors::default()),
        Some(delivery(b"\xf0hello"))
    );
    assert_eq!(
        socket.delivery(&text_to_kz2x_1(b""), &interfaces(), &Neighbors::default()),
        Some(delivery(b"\xf0"))
    );
}

#[test]
fn a_datagram_socket_reads_a_frame_to_its_ports_address_a_netrom_interfaces_or_qst() {
    let socket = connected(dgram());
    let interfaces = interfaces();
    assert_eq!(
        socket.delivery(
            &received("KZ2X-2", "vhf", 0xf0, b"nr"),
            &interfaces,
            &Neighbors::default()
        ),
        Some(delivery(b"nr"))
    );
    assert_eq!(
        socket.delivery(&received("QST", "vhf", 0xf0, b"qst"), &interfaces, &Neighbors::default()),
        Some(delivery(b"qst"))
    );
    assert_eq!(
        socket.delivery(
            &received("KZ2X-7", "vhf", 0xf0, b"kz2x"),
            &interfaces,
            &Neighbors::default()
        ),
        None
    );
    assert_eq!(
        socket.delivery(&received("KZ2X-1", "hf", 0xf0, b"hf"), &interfaces, &Neighbors::default()),
        None
    );
}

#[test]
fn a_raw_socket_reads_a_frame_to_any_address_it_is_given() {
    let socket = on_vhf(raw(0xf0));
    let to_kz2x_7 = received("KZ2X-7", "vhf", 0xf0, b"hi");
    assert_eq!(
        socket.delivery(&to_kz2x_7, &interfaces(), &Neighbors::default()),
        Some(delivery(b"\xf0hi"))
    );
}

#[test]
fn the_address_beside_a_datagram_is_its_header_as_heard() {
    let socket = on_vhf(raw(0xf0));
    let direct = Received { via: vec![], command: false, ..text_to_kz2x_1(b"hi") };
    let address: [u8; 72] =
        sockaddr_ax25(N0CALL_HEARD_ALONE_AS_RESPONSE, 0, &[]).try_into().unwrap();
    let expected = Delivery { datagram: Bytes::from_static(b"\xf0hi"), address };
    assert_eq!(socket.delivery(&direct, &interfaces(), &Neighbors::default()), Some(expected));
    let two =
        vec![Hop { id: id("KZ2X-1"), repeated: true }, Hop { id: id("G4KLX"), repeated: true }];
    let through_two = Received { via: two, ..text_to_kz2x_1(b"hi") };
    let address: [u8; 72] =
        sockaddr_ax25(N0CALL_WRITTEN, 2, &[KZ2X_1_REPEATED, G4KLX_REPEATED_LAST])
            .try_into()
            .unwrap();
    let expected = Delivery { datagram: Bytes::from_static(b"\xf0hi"), address };
    assert_eq!(socket.delivery(&through_two, &interfaces(), &Neighbors::default()), Some(expected));
}

fn sixteen(call: [u8; 7]) -> Vec<u8> {
    [&[0x03, 0x00][..], &call, &[0, 0, 0, 0, 0, 0, 0]].concat()
}

#[test]
fn siocax25getuid_asks_for_the_uid_of_the_address_and_the_other_uid_ioctls_are_eperm() {
    for mut socket in [dgram(), connected(raw(0xf0))] {
        let getuid = Call::Ioctl { request: 0x89e0, argument: sixteen(N0CALL) };
        assert_eq!(decide(&mut socket, getuid), Decision::Uid(id("N0CALL")));
        for request in [0x89e1, 0x89e2, 0x89e3] {
            let changing = Call::Ioctl { request, argument: sixteen(N0CALL) };
            assert_eq!(decide(&mut socket, changing), refused(Errno::PERM), "{request:#x}");
        }
    }
}

#[test]
fn an_unbound_datagram_socket_has_no_line() {
    assert_eq!(dgram().line(Cookie::new(7), Inode::new(4711)), None);
}

#[test]
fn a_bound_datagram_or_raw_socket_has_its_address_and_its_peer_once_connected_in_the_state_disconnected()
 {
    let on_port =
        "0000000000000007 ax0 KZ2X-7 * 0 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 4711\n";
    assert_eq!(on_vhf(dgram()).line(Cookie::new(7), Inode::new(4711)).as_deref(), Some(on_port));
    let peer = "0000000000000007 ax0 KZ2X-7 N0CALL-0,G4KLX-0 0 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 4711\n";
    assert_eq!(connected(raw(0xf0)).line(Cookie::new(7), Inode::new(4711)).as_deref(), Some(peer));
    let every = "0000000000000007 ??? KZ2X-7 * 0 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 4711\n";
    assert_eq!(
        bound(dgram(), Ports::Every).line(Cookie::new(7), Inode::new(4711)).as_deref(),
        Some(every)
    );
}

#[test]
fn a_datagram_socket_line_has_the_options_set_on_it() {
    let mut socket = on_vhf(dgram());
    assert_eq!(decide(&mut socket, setsockopt(AX25_WINDOW, 5)), done(&[]));
    assert_eq!(decide(&mut socket, setsockopt(2, 7)), done(&[]));
    let expected =
        "0000000000000007 ax0 KZ2X-7 * 0 0 0 0 0 7 0 3 0 300 0 0 0 10 3 5 256 0 0 4711\n";
    assert_eq!(socket.line(Cookie::new(7), Inode::new(4711)).as_deref(), Some(expected));
}

fn routes(port: [u8; 7], destination: [u8; 7]) -> Vec<u8> {
    let mut octets = [&port[..], &destination, &[0]].concat();
    octets.resize(71, 0);
    octets
}

#[test]
fn the_routing_ioctls_on_a_datagram_or_raw_socket_ask_packetd_as_on_a_sequenced_packet_socket() {
    for mut socket in [dgram(), connected(raw(0xf0))] {
        let added = Call::Ioctl { request: 0x890b, argument: routes(KZ2X_1, N0CALL) };
        let decided =
            socket.decide(added, Association::AnyAddress, Privilege::Privileged, &interfaces());
        let change = Change::AddAx25 {
            port: "vhf".parse::<port::Name>().unwrap(),
            address: id("N0CALL"),
            via: Path::new(Vec::new()).unwrap(),
        };
        assert_eq!(decided, Decision::Route(change));
        let deleted = Call::Ioctl { request: 0x890c, argument: routes(KZ2X_1, N0CALL) };
        let decided =
            socket.decide(deleted, Association::AnyAddress, Privilege::Privileged, &interfaces());
        let change = Change::RemoveAx25 {
            port: "vhf".parse::<port::Name>().unwrap(),
            address: id("N0CALL"),
        };
        assert_eq!(decided, Decision::Route(change));
        let unprivileged = Call::Ioctl { request: 0x890b, argument: routes(KZ2X_1, N0CALL) };
        assert_eq!(decide(&mut socket, unprivileged), refused(Errno::PERM));
    }
}

#[test]
fn siocax25ctlcon_on_a_datagram_or_raw_socket_asks_the_table_for_the_circuit() {
    let kz2x_7 = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x0e];
    let addresses = [&KZ2X_1[..], &kz2x_7, &N0CALL, &[0; 3]].concat();
    let mut ctl = [&addresses[..], &99_u32.to_le_bytes(), &[0; 12]].concat();
    ctl.resize(104, 0);
    let control = crate::linux::ax25::Control {
        port: id("KZ2X-1"),
        source: id("KZ2X-7"),
        destination: id("N0CALL"),
        digipeaters: Path::new(Vec::new()).unwrap(),
        action: crate::linux::ax25::Action::Kill,
    };
    for mut socket in [dgram(), connected(raw(0xf0))] {
        let asked = Call::Ioctl { request: 0x89e8, argument: ctl.clone() };
        let decided =
            socket.decide(asked, Association::AnyAddress, Privilege::Privileged, &interfaces());
        assert_eq!(decided, Decision::Control(control.clone()));
    }
}
