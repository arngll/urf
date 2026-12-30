// SPDX-License-Identifier: ISC

use super::*;

const AX25_PIDINCL: i32 = 8;
const AX25_PACLEN: i32 = 10;

fn stream_bound_on_vhf() -> Connection {
    let mut socket = Connection::new(CircuitKind::Stream, ClientPid::TEXT);
    let hold = Hold { address: id("KZ2X-7"), on: Ports::One(vhf()) };
    socket.bound(Holding::Station(hold));
    socket
}

fn stream_with_paclen_128() -> Vec<Setting> {
    vec![Setting::Stream(true), Setting::Paclen(Bounded::new(128).unwrap())]
}

#[test]
fn the_type_of_a_stream_socket_is_sock_stream() {
    let mut socket = stream_bound_on_vhf();
    assert_eq!(decide(&mut socket, getsockopt(SOL_SOCKET, SO_TYPE, 4)), done(&[1, 0, 0, 0]));
}

#[test]
fn a_connect_on_a_stream_socket_places_a_stream_call_with_its_paclen() {
    let mut socket = stream_bound_on_vhf();
    assert_eq!(decide(&mut socket, setsockopt(AX25_PACLEN, &int(128))), done(&[]));
    assert_eq!(decide(&mut socket, connect(to_n0call())), placing(stream_with_paclen_128()));
}

#[test]
fn a_call_to_a_stream_listener_is_answered_as_a_stream_with_its_paclen_by_a_stream_socket() {
    let mut listener = stream_bound_on_vhf();
    decide(&mut listener, setsockopt(AX25_PACLEN, &int(128)));
    listener.bound(self::listener(Ports::One(vhf()), Iamdigi::Off, 5));
    let Answer { settings, mut socket, .. } = answered(&listener, "vhf");
    let expected = [vec![Setting::Pid(ClientPid::TEXT)], stream_with_paclen_128()].concat();
    assert_eq!(settings, Settings::new(expected).unwrap());
    assert_eq!(decide(&mut socket, getsockopt(SOL_SOCKET, SO_TYPE, 4)), done(&[1, 0, 0, 0]));
}

#[test]
fn ax25_pidincl_is_enoprotoopt_on_a_stream_socket() {
    let mut socket = stream_bound_on_vhf();
    for value in [0, 1] {
        let set = decide(&mut socket, setsockopt(AX25_PIDINCL, &int(value)));
        assert_eq!(set, refused(Errno::NOPROTOOPT), "{value}");
    }
    let read = decide(&mut socket, getsockopt(SOL_AX25_LEVEL, AX25_PIDINCL, 4));
    assert_eq!(read, refused(Errno::NOPROTOOPT));
}

#[test]
fn sendto_the_peer_on_a_stream_socket_writes_more_than_the_interfaces_mtu() {
    let mut socket = stream_bound_on_vhf();
    decide(&mut socket, connect(to_n0call()));
    socket.connected(Asker::Waiting);
    let long = [b'x'; 5000];
    let expected = Decision::ReplyAndWrite {
        reply: Reply::Done { result: 5000, data: Vec::new() },
        packet: Bytes::copy_from_slice(&long),
    };
    let flags = libc::MSG_EOR;
    assert_eq!(decide(&mut socket, send_to(flags, to_n0call(), &long)), expected);
    let another = short(G4KLX);
    assert_eq!(decide(&mut socket, send_to(0, another, b"hi")), refused(Errno::ISCONN));
}
