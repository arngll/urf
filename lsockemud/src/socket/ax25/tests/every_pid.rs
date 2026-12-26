// SPDX-License-Identifier: ISC

use urf::ax25::wire::Behalf;

use super::*;
use crate::testing::addresses::repeated;

const AX25_PIDINCL: i32 = 8;
const AX25_IAMDIGI: i32 = 12;

fn with_option(mut socket: Seqpacket, name: i32, value: u32) -> Seqpacket {
    assert_eq!(decide(&mut socket, setsockopt(name, &int(value))), done(&[]));
    socket
}

fn every_pid_place() -> Place<Ax25> {
    let via = Path::new(vec![id("G4KLX")]).unwrap();
    let dial = dial(via, "vhf", vec![Setting::EveryPid(true)]);
    Place { from: Origin::Held(from("KZ2X-7", "vhf")), dial }
}

fn connected_with(mut socket: Seqpacket, address: Vec<u8>, place: Place<Ax25>) -> Seqpacket {
    assert_eq!(decide(&mut socket, connect(address)), Decision::Place(place));
    assert_eq!(
        socket.connected(Asker::Waiting),
        ConnectOutcome::Reply(Reply::Done { result: 0, data: Vec::new() })
    );
    socket
}

fn connected_with_every_pid() -> Seqpacket {
    let socket = with_option(bound_on_vhf(), AX25_PIDINCL, 1);
    connected_with(socket, to_n0call(), every_pid_place())
}

fn under(pid: u8, data: &'static [u8]) -> Under {
    Under { pid, data: Bytes::from_static(data) }
}

fn written(socket: &Seqpacket, packet: &'static [u8]) -> Written<Ax25> {
    socket.written(Bytes::from_static(packet))
}

fn hi() -> Written<Ax25> {
    Written::Send(Bytes::from_static(b"hi"))
}

#[test]
fn a_socket_with_pidincl_writes_each_packet_under_the_pid_in_front_of_it() {
    let socket = connected_with_every_pid();
    assert_eq!(written(&socket, b"\xf0hi"), hi());
    assert_eq!(written(&socket, b"\xccip"), Written::Under(under(0xCC, b"ip")));
    assert_eq!(written(&socket, b"\xcd"), Written::Under(under(0xCD, b"")));
    assert_eq!(written(&socket, b""), Written::Dropped);
}

#[test]
fn a_packet_under_a_pid_packetd_keeps_is_dropped_and_the_circuit_stays() {
    let socket = connected_with_every_pid();
    for packet in [b"\x01x25", b"\x08seg", b"\xcfnod"] {
        assert_eq!(written(&socket, packet), Written::Dropped, "{packet:?}");
    }
}

#[test]
fn a_socket_with_pidincl_reads_each_packet_with_its_pid_in_front() {
    let socket = connected_with_every_pid();
    let read = |pid, data| socket.received_under(under(pid, data));
    assert_eq!(read(0xF0, b"hi"), Some(Bytes::from_static(b"\xf0hi")));
    assert_eq!(read(0xCC, b"ip"), Some(Bytes::from_static(b"\xccip")));
    assert_eq!(read(0xCC, b""), Some(Bytes::from_static(b"\xcc")));
}

#[test]
fn sendto_writes_under_the_pid_in_front_as_a_write_does() {
    let mut socket = connected_with_every_pid();
    let reply = Reply::Done { result: 3, data: Vec::new() };
    let packet = under(0xCC, b"ip");
    assert_eq!(
        decide(&mut socket, send_to(0, to_n0call(), b"\xccip")),
        Decision::ReplyAndWriteUnder { reply, packet }
    );
    assert_eq!(decide(&mut socket, send_to(0, to_n0call(), b"\xf0hi")), writes(b"hi", 3));
    assert_eq!(decide(&mut socket, send_to(0, to_n0call(), b"\xcfhi")), sent(3));
}

#[test]
fn a_socket_whose_pidincl_is_cleared_once_connected_has_its_protocol_alone() {
    let socket = with_option(connected_with_every_pid(), AX25_PIDINCL, 0);
    assert_eq!(written(&socket, b"hi"), hi());
    assert_eq!(socket.received_under(under(0xF0, b"hi")), Some(Bytes::from_static(b"hi")));
    assert_eq!(socket.received_under(under(0xCC, b"ip")), None);

    let ip = with_option(bound_under(0xCC), AX25_PIDINCL, 1);
    let ip = connected_with(ip, to_n0call(), every_pid_place());
    let ip = with_option(ip, AX25_PIDINCL, 0);
    assert_eq!(written(&ip, b"hi"), Written::Under(under(0xCC, b"hi")));
    assert_eq!(ip.received_under(under(0xCC, b"hi")), Some(Bytes::from_static(b"hi")));
}

fn bound_under(pid: u8) -> Seqpacket {
    let mut socket = Seqpacket::new(ClientPid::try_from(pid).unwrap());
    socket.bound(Holding::Station(Hold { address: id("KZ2X-7"), on: Ports::One(vhf()) }));
    socket
}

#[test]
fn a_connect_after_pidincl_is_cleared_asks_for_the_protocol_alone() {
    let mut socket = with_option(bound_on_vhf(), AX25_PIDINCL, 1);
    decide(&mut socket, connect(to_n0call()));
    socket.failed(Errno::TIMEDOUT, Asker::Waiting);
    let mut socket = with_option(socket, AX25_PIDINCL, 0);
    assert_eq!(decide(&mut socket, connect(to_n0call())), placing(Vec::new()));
    socket.connected(Asker::Waiting);
    let socket = with_option(socket, AX25_PIDINCL, 1);
    assert_eq!(written(&socket, b"\xccip"), Written::Dropped);
}

#[test]
fn a_listener_with_pidincl_answers_with_every_pid_and_so_does_its_accepted_socket() {
    let mut listener = with_option(bound_on_vhf(), AX25_PIDINCL, 1);
    listener.bound(self::listener(Ports::One(vhf()), Iamdigi::Off, 5));
    let Answer { settings, socket, .. } = answered(&listener, "vhf");
    assert_eq!(settings, Settings::new(vec![Setting::EveryPid(true)]).unwrap());
    assert_eq!(written(&socket, b"\xccip"), Written::Under(under(0xCC, b"ip")));
    assert_eq!(written(&socket, b"\xcfnod"), Written::Dropped);
}

#[test]
fn a_digipeater_listener_with_pidincl_writes_under_every_pid_but_a_segments() {
    let mut listener = with_option(bound_on_vhf(), AX25_PIDINCL, 1);
    listener.bound(self::listener(Ports::One(vhf()), Iamdigi::On, 5));
    let Answer { settings, socket, .. } = answered(&listener, "vhf");
    assert_eq!(settings, Settings::new(vec![Setting::EveryPid(true)]).unwrap());
    assert_eq!(written(&socket, b"\xcfnod"), Written::Under(under(0xCF, b"nod")));
    assert_eq!(written(&socket, b"\x01x25"), Written::Under(under(0x01, b"x25")));
    assert_eq!(written(&socket, b"\x08seg"), Written::Dropped);
}

#[test]
fn a_connect_through_a_digipeater_with_pidincl_asks_for_every_pid_whatever_the_protocol() {
    let address = sockaddr_ax25(N0CALL, 1, &[repeated(KZ2X_1)]);
    let behalf = Some(Behalf { source: id("KZ2X-7"), behind: vec![] });
    let dial = dial(Path::DIRECT, "vhf", vec![Setting::EveryPid(true)]);
    let from = Name { role: Role::Digipeater, ..from("KZ2X-1", "vhf") };
    let place = Place { from: Origin::Held(from), dial: Dial { behalf, ..dial } };
    for pid in [0xF0, 0xCC] {
        let socket = with_option(bound_under(pid), AX25_PIDINCL, 1);
        let socket = with_option(socket, AX25_IAMDIGI, 1);
        let socket = connected_with(socket, address.clone(), place.clone());
        assert_eq!(written(&socket, b"\xcfnod"), Written::Under(under(0xCF, b"nod")));
    }
}
