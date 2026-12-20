// SPDX-License-Identifier: ISC

use rax25_wire::{Call, Family, Kind, Name, Reply, Request};
use rustix::io::Errno;

use super::*;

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

fn ax25(kind: Kind, pid: u8) -> Socket {
    Socket { family: Family::Ax25, kind, protocol: Some(Protocol::Pid(pid)) }
}

fn packet(kind: Kind, frames: Frames) -> Socket {
    Socket { family: Family::Packet, kind, protocol: Some(Protocol::Frames(frames)) }
}

fn assert_created(cases: &[((i32, i32, i32), Socket)]) {
    for &((domain, kind, protocol), expected) in cases {
        let created = Socket::create(domain, kind, protocol);
        assert_eq!(created, Ok(expected), "({domain}, {kind:#x}, {protocol:#x})");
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
        ((AF_AX25, SOCK_SEQPACKET, 0), ax25(Kind::Seqpacket, 0xf0)),
        ((AF_AX25, SOCK_SEQPACKET, 3), ax25(Kind::Seqpacket, 0xf0)),
        ((AF_AX25, SOCK_DGRAM, 0), ax25(Kind::Dgram, 0xf0)),
        ((AF_AX25, SOCK_DGRAM, 3), ax25(Kind::Dgram, 0xf0)),
        ((AF_AX25, SOCK_RAW, 0), ax25(Kind::Raw, 0)),
        ((AF_AX25, SOCK_RAW, 3), ax25(Kind::Raw, 3)),
    ]);
}

#[test]
fn an_ax25_socket_of_another_protocol_carries_that_pid() {
    assert_created(&[
        ((AF_AX25, SOCK_SEQPACKET, 0x06), ax25(Kind::Seqpacket, 0x06)),
        ((AF_AX25, SOCK_SEQPACKET, 0xff), ax25(Kind::Seqpacket, 0xff)),
        ((AF_AX25, SOCK_DGRAM, 0xcc), ax25(Kind::Dgram, 0xcc)),
        ((AF_AX25, SOCK_DGRAM, 0xcf), ax25(Kind::Dgram, 0xcf)),
        ((AF_AX25, SOCK_RAW, 0xcc), ax25(Kind::Raw, 0xcc)),
        ((AF_AX25, SOCK_RAW, 0x01), ax25(Kind::Raw, 0x01)),
    ]);
}

#[test]
fn netrom_and_rose_sockets_have_no_protocol() {
    assert_created(&[
        (
            (AF_NETROM, SOCK_SEQPACKET, 0),
            Socket { family: Family::Netrom, kind: Kind::Seqpacket, protocol: None },
        ),
        (
            (AF_ROSE, SOCK_SEQPACKET, 0),
            Socket { family: Family::Rose, kind: Kind::Seqpacket, protocol: None },
        ),
    ]);
}

#[test]
fn a_packet_socket_sees_ax25_frames_or_all_of_them() {
    assert_created(&[
        ((AF_PACKET, SOCK_PACKET, ETH_P_AX25), packet(Kind::Packet, Frames::Ax25)),
        ((AF_PACKET, SOCK_RAW, ETH_P_AX25), packet(Kind::Raw, Frames::Ax25)),
        ((AF_PACKET, SOCK_DGRAM, ETH_P_AX25), packet(Kind::Dgram, Frames::Ax25)),
        ((AF_PACKET, SOCK_PACKET, ETH_P_ALL), packet(Kind::Packet, Frames::All)),
    ]);
}

#[test]
fn nonblock_and_cloexec_are_not_part_of_the_type() {
    assert_created(&[
        ((AF_AX25, SOCK_SEQPACKET | SOCK_NONBLOCK | SOCK_CLOEXEC, 0), ax25(Kind::Seqpacket, 0xf0)),
        ((AF_PACKET, SOCK_PACKET | SOCK_NONBLOCK, ETH_P_ALL), packet(Kind::Packet, Frames::All)),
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
fn a_socket_is_named_for_its_family_its_type_and_its_number() {
    let socket = ax25(Kind::Dgram, 0xf0);
    assert_eq!(socket.named(0x2a), Name { family: Family::Ax25, kind: Kind::Dgram, cookie: 0x2a });
    assert_eq!(socket.named(0x2a).to_string(), "rax25/ax25/dgram/2a");
}

#[test]
fn a_socket_answers_every_request_with_eopnotsupp_for_now() {
    let requests = [
        Request::Call(Call::Bind { address: b"\x03\x00" }),
        Request::Call(Call::Connect { nonblocking: true, address: b"\x03\x00" }),
        Request::Call(Call::Filled { count: 3 }),
        Request::Call(Call::Listen { backlog: 5 }),
        Request::Call(Call::GetSockName),
        Request::Call(Call::GetPeerName),
        Request::Call(Call::SetSockOpt { level: 257, name: 1, value: &[4, 0, 0, 0] }),
        Request::Call(Call::GetSockOpt { level: 257, name: 1, length: 4 }),
        Request::Call(Call::Ioctl { request: 0x89e9, argument: &[] }),
        Request::Call(Call::Shutdown { how: 2 }),
        Request::Call(Call::SendTo { flags: 0, address: b"\x03\x00", payload: b"hi" }),
    ];
    for request in requests {
        assert_eq!(answer(&request), Reply::Failed { errno: 95 }, "{request:?}");
    }
}

#[test]
fn a_request_is_read_once_and_kept_with_its_message() {
    let asked = Asked::read(Request::Call(Call::Listen { backlog: 7 }).write()).unwrap();
    assert_eq!(*asked.request(), Request::Call(Call::Listen { backlog: 7 }));
    assert_eq!(Asked::read(vec![2, 6]).err(), Some(rax25_wire::Error::Version(2)));
}
