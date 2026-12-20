// SPDX-License-Identifier: ISC

use bytes::Bytes;
use rax25_wire::{Family, Kind, Reply, Request};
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

fn read(request: rax25_wire::Call<'_>) -> Call {
    let message = Bytes::from(Request::Call(request).write());
    let Ok(Request::Call(call)) = Request::read(&message) else {
        panic!("{request:?} does not read back");
    };
    Call::new(call, &message)
}

#[test]
fn a_call_read_from_a_message_holds_what_the_message_carried() {
    let cases = [
        (
            rax25_wire::Call::Bind { address: b"\x03\x00" },
            Call::Bind { address: Bytes::from_static(b"\x03\x00") },
        ),
        (
            rax25_wire::Call::Connect { nonblocking: true, address: b"\x03\x01" },
            Call::Connect { nonblocking: true, address: Bytes::from_static(b"\x03\x01") },
        ),
        (rax25_wire::Call::Filled { count: 3 }, Call::Filled { count: 3 }),
        (rax25_wire::Call::Listen { backlog: 5 }, Call::Listen { backlog: 5 }),
        (rax25_wire::Call::GetSockName, Call::GetSockName),
        (rax25_wire::Call::GetPeerName, Call::GetPeerName),
        (
            rax25_wire::Call::SetSockOpt { level: 257, name: 1, value: &[4, 0, 0, 0] },
            Call::SetSockOpt { level: 257, name: 1, value: Bytes::from_static(&[4, 0, 0, 0]) },
        ),
        (
            rax25_wire::Call::GetSockOpt { level: 257, name: 1, length: 4 },
            Call::GetSockOpt { level: 257, name: 1, length: 4 },
        ),
        (
            rax25_wire::Call::Ioctl { request: 0x89e9, argument: &[7] },
            Call::Ioctl { request: 0x89e9, argument: Bytes::from_static(&[7]) },
        ),
        (rax25_wire::Call::Shutdown { how: 2 }, Call::Shutdown { how: 2 }),
        (
            rax25_wire::Call::SendTo { flags: 0x40, address: b"\x03\x00", payload: b"hi" },
            Call::SendTo {
                flags: 0x40,
                address: Bytes::from_static(b"\x03\x00"),
                payload: Bytes::from_static(b"hi"),
            },
        ),
    ];
    for (request, expected) in cases {
        assert_eq!(read(request), expected, "{request:?}");
    }
}

#[test]
fn a_call_shares_the_octets_of_its_message_and_copies_none() {
    let message = Bytes::from_static(&[1, 12, 0x40, 0, 0, 0, 2, 0, 0, 0, 3, 0, b'h', b'i']);
    let Ok(Request::Call(call)) = Request::read(&message) else { panic!("not a call") };
    let Call::SendTo { address, payload, .. } = Call::new(call, &message) else {
        panic!("not sendto");
    };
    assert_eq!(address.as_ptr(), message[10..].as_ptr());
    assert_eq!(payload.as_ptr(), message[12..].as_ptr());
}

#[test]
fn a_socket_answers_every_call_with_eopnotsupp_for_now() {
    let calls = [
        Call::Bind { address: Bytes::from_static(b"\x03\x00") },
        Call::Connect { nonblocking: true, address: Bytes::from_static(b"\x03\x00") },
        Call::Filled { count: 3 },
        Call::Listen { backlog: 5 },
        Call::GetSockName,
        Call::GetPeerName,
        Call::SetSockOpt { level: 257, name: 1, value: Bytes::from_static(&[4, 0, 0, 0]) },
        Call::GetSockOpt { level: 257, name: 1, length: 4 },
        Call::Ioctl { request: 0x89e9, argument: Bytes::new() },
        Call::Shutdown { how: 2 },
        Call::SendTo {
            flags: 0,
            address: Bytes::from_static(b"\x03\x00"),
            payload: Bytes::from_static(b"hi"),
        },
    ];
    for call in calls {
        assert_eq!(answer(&call), Reply::Failed { errno: 95 }, "{call:?}");
    }
}
