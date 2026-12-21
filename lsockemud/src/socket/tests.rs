// SPDX-License-Identifier: ISC

use rax25_wire::{Call, Family, Kind, Reply};
use rustix::io::Errno;
use rustix::process::Uid;
use urf::wire::ax25::ClientPid;
use urf::wire::calls;

use super::*;
use crate::circuit;
use crate::pair::{Cookie, End};

const AF_UNIX: i32 = 1;
const AF_INET: i32 = 2;
const AF_AX25: i32 = 3;
const AF_NETROM: i32 = 6;
const AF_ROSE: i32 = 11;
const AF_PACKET: i32 = 17;

const SOCK_STREAM: i32 = 1;
const SOCK_DGRAM: i32 = 2;
const SOCK_RAW: i32 = 3;
const SOCK_SEQPACKET: i32 = 5;
const SOCK_PACKET: i32 = 10;
const SOCK_NONBLOCK: i32 = 0o4000;
const SOCK_CLOEXEC: i32 = 0o2000000;

const ETH_P_AX25: i32 = 0x0200;
const ETH_P_ALL: i32 = 0x0300;
const ETH_P_IP: i32 = 0x0008;

fn seqpacket(pid: u8) -> Socket {
    Socket::Ax25(Ax25::Seqpacket(ax25::Seqpacket::new(ClientPid::try_from(pid).unwrap())))
}

fn dgram(pid: u8) -> Socket {
    Socket::Ax25(Ax25::Datagram(ax25::Datagram::new(ax25::Type::Dgram, pid)))
}

fn raw(pid: u8) -> Socket {
    Socket::Ax25(Ax25::Datagram(ax25::Datagram::new(ax25::Type::Raw, pid)))
}

fn packet(kind: packet::Type, frames: Frames) -> Socket {
    Socket::Packet(packet::Packet::new(kind, frames))
}

fn assert_created(cases: &[((i32, i32, i32), Socket)]) {
    for ((domain, kind, protocol), expected) in cases {
        let created = Socket::create(*domain, *kind, *protocol);
        assert_eq!(created.as_ref(), Ok(expected), "({domain}, {kind:#x}, {protocol:#x})");
    }
}

fn assert_refused(cases: &[(i32, i32, i32)], errno: Errno) {
    for &(domain, kind, protocol) in cases {
        let created = Socket::create(domain, kind, protocol);
        assert_eq!(created, Err(errno), "({domain}, {kind:#x}, {protocol:#x})");
    }
}

#[test]
fn an_ax25_socket_of_protocol_0_or_pf_ax25_carries_text_unless_it_is_raw() {
    assert_created(&[
        ((AF_AX25, SOCK_SEQPACKET, 0), seqpacket(0xf0)),
        ((AF_AX25, SOCK_SEQPACKET, 3), seqpacket(0xf0)),
        ((AF_AX25, SOCK_DGRAM, 0), dgram(0xf0)),
        ((AF_AX25, SOCK_DGRAM, 3), dgram(0xf0)),
        ((AF_AX25, SOCK_RAW, 0), raw(0)),
        ((AF_AX25, SOCK_RAW, 3), raw(3)),
    ]);
}

#[test]
fn an_ax25_socket_of_another_protocol_carries_that_pid() {
    assert_created(&[
        ((AF_AX25, SOCK_SEQPACKET, 0x06), seqpacket(0x06)),
        ((AF_AX25, SOCK_SEQPACKET, 0xff), seqpacket(0xff)),
        ((AF_AX25, SOCK_DGRAM, 0xcc), dgram(0xcc)),
        ((AF_AX25, SOCK_DGRAM, 0xcf), dgram(0xcf)),
        ((AF_AX25, SOCK_RAW, 0xcc), raw(0xcc)),
        ((AF_AX25, SOCK_RAW, 0x01), raw(0x01)),
    ]);
}

#[test]
fn netrom_and_rose_sockets_have_no_protocol() {
    assert_created(&[
        ((AF_NETROM, SOCK_SEQPACKET, 0), Socket::Netrom(netrom::Seqpacket::new())),
        ((AF_ROSE, SOCK_SEQPACKET, 0), Socket::Rose(rose::Seqpacket::new())),
    ]);
}

#[test]
fn a_packet_socket_sees_ax25_frames_or_all_of_them() {
    assert_created(&[
        ((AF_PACKET, SOCK_PACKET, ETH_P_AX25), packet(packet::Type::Packet, Frames::Ax25)),
        ((AF_PACKET, SOCK_RAW, ETH_P_AX25), packet(packet::Type::Raw, Frames::Ax25)),
        ((AF_PACKET, SOCK_DGRAM, ETH_P_AX25), packet(packet::Type::Dgram, Frames::Ax25)),
        ((AF_PACKET, SOCK_PACKET, ETH_P_ALL), packet(packet::Type::Packet, Frames::All)),
    ]);
}

#[test]
fn a_socket_says_its_family_and_type() {
    let cases = [
        (seqpacket(0xf0), Family::Ax25, Kind::Seqpacket),
        (dgram(0xf0), Family::Ax25, Kind::Dgram),
        (raw(0), Family::Ax25, Kind::Raw),
        (Socket::Netrom(netrom::Seqpacket::new()), Family::Netrom, Kind::Seqpacket),
        (Socket::Rose(rose::Seqpacket::new()), Family::Rose, Kind::Seqpacket),
        (packet(packet::Type::Packet, Frames::All), Family::Packet, Kind::Packet),
        (packet(packet::Type::Raw, Frames::Ax25), Family::Packet, Kind::Raw),
        (packet(packet::Type::Dgram, Frames::Ax25), Family::Packet, Kind::Dgram),
    ];
    for (socket, family, kind) in cases {
        assert_eq!((socket.family(), socket.kind()), (family, kind), "{socket:?}");
    }
}

#[test]
fn nonblock_and_cloexec_are_not_part_of_the_type() {
    assert_created(&[
        ((AF_AX25, SOCK_SEQPACKET | SOCK_NONBLOCK | SOCK_CLOEXEC, 0), seqpacket(0xf0)),
        (
            (AF_PACKET, SOCK_PACKET | SOCK_NONBLOCK, ETH_P_ALL),
            packet(packet::Type::Packet, Frames::All),
        ),
    ]);
}

#[test]
fn any_other_flag_in_the_type_is_einval_whatever_the_family() {
    assert_refused(
        &[
            (AF_AX25, SOCK_SEQPACKET | 0x4000_0000, 0),
            (AF_NETROM, SOCK_SEQPACKET | 0x100, 0),
            (AF_PACKET, SOCK_PACKET | 0x10, ETH_P_ALL),
            (AF_INET, SOCK_STREAM | 0x100, 0),
        ],
        Errno::INVAL,
    );
}

#[test]
fn a_type_beyond_the_kernels_types_is_einval() {
    assert_refused(
        &[(AF_AX25, 11, 0), (AF_AX25, 15, 0), (AF_NETROM, 12, 0), (AF_ROSE, 11, 0)],
        Errno::INVAL,
    );
}

#[test]
fn an_ax25_protocol_outside_an_octet_is_einval_before_the_type_is_looked_at() {
    assert_refused(
        &[
            (AF_AX25, SOCK_SEQPACKET, 256),
            (AF_AX25, SOCK_DGRAM, -1),
            (AF_AX25, SOCK_RAW, 0x1_0000),
            (AF_AX25, SOCK_STREAM, 256),
        ],
        Errno::INVAL,
    );
}

#[test]
fn an_ax25_type_the_family_lacks_is_esocktnosupport() {
    assert_refused(
        &[(AF_AX25, SOCK_STREAM, 0), (AF_AX25, 0, 0), (AF_AX25, SOCK_PACKET, 0), (AF_AX25, 4, 0)],
        Errno::SOCKTNOSUPPORT,
    );
}

#[test]
fn an_ax25_seqpacket_socket_for_a_protocol_the_kernel_carried_itself_is_esocktnosupport() {
    assert_refused(
        &[
            (AF_AX25, SOCK_SEQPACKET, 0x08),
            (AF_AX25, SOCK_SEQPACKET, 0xcc),
            (AF_AX25, SOCK_SEQPACKET, 0xcd),
            (AF_AX25, SOCK_SEQPACKET, 0xcf),
            (AF_AX25, SOCK_SEQPACKET, 0x01),
        ],
        Errno::SOCKTNOSUPPORT,
    );
}

#[test]
fn a_netrom_or_rose_socket_other_than_seqpacket_of_protocol_0_is_esocktnosupport() {
    assert_refused(
        &[
            (AF_NETROM, SOCK_DGRAM, 0),
            (AF_NETROM, SOCK_STREAM, 0),
            (AF_NETROM, SOCK_SEQPACKET, 1),
            (AF_NETROM, SOCK_SEQPACKET, 0xcf),
            (AF_ROSE, SOCK_RAW, 0),
            (AF_ROSE, SOCK_SEQPACKET, 1),
            (AF_ROSE, SOCK_SEQPACKET, -1),
        ],
        Errno::SOCKTNOSUPPORT,
    );
}

#[test]
fn a_packet_socket_not_for_ax25_frames_is_eprotonosupport() {
    assert_refused(
        &[
            (AF_PACKET, SOCK_RAW, ETH_P_ALL),
            (AF_PACKET, SOCK_DGRAM, ETH_P_ALL),
            (AF_PACKET, SOCK_RAW, ETH_P_IP),
            (AF_PACKET, SOCK_SEQPACKET, ETH_P_AX25),
            (AF_PACKET, SOCK_PACKET, 0),
        ],
        Errno::PROTONOSUPPORT,
    );
}

#[test]
fn a_family_not_ours_is_eafnosupport() {
    assert_refused(
        &[(AF_UNIX, SOCK_SEQPACKET, 0), (AF_INET, SOCK_STREAM, 0), (-1, SOCK_DGRAM, 0)],
        Errno::AFNOSUPPORT,
    );
}

#[test]
fn a_socket_answers_every_call_with_eopnotsupp_for_now() {
    let calls = [
        Call::Bind { address: b"\x03\x00".to_vec() },
        Call::Connect { nonblocking: true, address: b"\x03\x00".to_vec() },
        Call::Filled { count: 3 },
        Call::Listen { backlog: 5 },
        Call::GetSockName,
        Call::GetPeerName,
        Call::SetSockOpt { level: 257, name: 1, value: vec![4, 0, 0, 0] },
        Call::GetSockOpt { level: 257, name: 1, length: 4 },
        Call::Ioctl { request: 0x89e9, argument: Vec::new() },
        Call::Shutdown { how: 2 },
        Call::SendTo { flags: 0, address: b"\x03\x00".to_vec(), payload: b"hi".to_vec() },
    ];
    for call in calls {
        assert_eq!(answer(&call), Reply::Failed { errno: 95 }, "{call:?}");
    }
}

#[test]
fn an_ax25_seqpacket_socket_is_carried_by_the_circuit_task_with_the_ax25_names() {
    let _: fn(
        Cookie,
        ax25::Seqpacket,
        names::Handle<calls::Ax25>,
        End,
        Host,
        Table,
    ) -> circuit::Socket<ax25::Seqpacket> = circuit::Socket::new;
    let _: fn(circuit::Accepted<ax25::Seqpacket>) -> Accepted = Accepted::from;
}

#[test]
fn a_netrom_seqpacket_socket_is_carried_by_the_circuit_task_with_the_netrom_names() {
    let _: fn(
        Cookie,
        netrom::Seqpacket,
        names::Handle<calls::Netrom>,
        End,
        Host,
        Table,
    ) -> circuit::Socket<netrom::Seqpacket> = circuit::Socket::new;
    let _: fn(circuit::Accepted<netrom::Seqpacket>) -> Accepted = Accepted::from;
    let _: fn(&Host) -> &names::Handle<calls::Netrom> = |host| &host.netrom;
}

#[test]
fn a_rose_seqpacket_socket_is_carried_by_the_circuit_task_with_the_rose_names() {
    let _: fn(
        Cookie,
        rose::Seqpacket,
        names::Handle<calls::Rose>,
        End,
        Host,
        Table,
    ) -> circuit::Socket<rose::Seqpacket> = circuit::Socket::new;
    let _: fn(circuit::Accepted<rose::Seqpacket>) -> Accepted = Accepted::from;
    let _: fn(&Host) -> &names::Handle<calls::Rose> = |host| &host.rose;
}

#[test]
fn the_superuser_and_the_user_lsockemud_runs_as_are_privileged_and_no_one_else() {
    let own = Uid::from_raw(1000);
    assert_eq!(Privilege::of(Uid::ROOT, own), Privilege::Privileged);
    assert_eq!(Privilege::of(own, own), Privilege::Privileged);
    assert_eq!(Privilege::of(Uid::from_raw(1001), own), Privilege::Unprivileged);
    assert_eq!(Privilege::of(Uid::ROOT, Uid::ROOT), Privilege::Privileged);
}
