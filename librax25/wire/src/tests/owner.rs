// SPDX-License-Identifier: ISC

use crate::{Family, Kind, Owner, owner};

const AF_UNIX: i32 = 1;
const AF_INET: i32 = 2;
const AF_AX25: i32 = 3;
const AF_NETROM: i32 = 6;
const AF_INET6: i32 = 10;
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

fn ours(family: Family, kind: Kind) -> Owner {
    Owner::Ours { family, kind: Some(kind) }
}

fn without_a_type(family: Family) -> Owner {
    Owner::Ours { family, kind: None }
}

fn assert_owners(cases: &[((i32, i32, i32), Owner)]) {
    for &((domain, kind, protocol), expected) in cases {
        assert_eq!(owner(domain, kind, protocol), expected, "({domain}, {kind:#x}, {protocol:#x})");
    }
}

#[test]
fn an_ax25_socket_of_each_type_the_family_has_is_ours() {
    assert_owners(&[
        ((AF_AX25, SOCK_SEQPACKET, 0), ours(Family::Ax25, Kind::Seqpacket)),
        ((AF_AX25, SOCK_STREAM, 0), ours(Family::Ax25, Kind::Stream)),
        ((AF_AX25, SOCK_DGRAM, 0), ours(Family::Ax25, Kind::Dgram)),
        ((AF_AX25, SOCK_RAW, 0), ours(Family::Ax25, Kind::Raw)),
    ]);
}

#[test]
fn netrom_and_rose_sockets_are_sequenced_packets_or_streams() {
    assert_owners(&[
        ((AF_NETROM, SOCK_SEQPACKET, 0), ours(Family::Netrom, Kind::Seqpacket)),
        ((AF_ROSE, SOCK_SEQPACKET, 0), ours(Family::Rose, Kind::Seqpacket)),
        ((AF_NETROM, SOCK_STREAM, 0), ours(Family::Netrom, Kind::Stream)),
        ((AF_ROSE, SOCK_STREAM, 0), ours(Family::Rose, Kind::Stream)),
    ]);
}

#[test]
fn a_type_is_read_without_its_flag_bits() {
    assert_owners(&[
        ((AF_AX25, SOCK_SEQPACKET | SOCK_NONBLOCK, 0), ours(Family::Ax25, Kind::Seqpacket)),
        ((AF_AX25, SOCK_DGRAM | SOCK_CLOEXEC, 0), ours(Family::Ax25, Kind::Dgram)),
        ((AF_AX25, SOCK_STREAM | SOCK_NONBLOCK, 0), ours(Family::Ax25, Kind::Stream)),
        (
            (AF_NETROM, SOCK_SEQPACKET | SOCK_NONBLOCK | SOCK_CLOEXEC, 0),
            ours(Family::Netrom, Kind::Seqpacket),
        ),
        ((AF_ROSE, SOCK_SEQPACKET | 0x4000_0000, 0), ours(Family::Rose, Kind::Seqpacket)),
        ((AF_PACKET, SOCK_PACKET | SOCK_CLOEXEC, ETH_P_AX25), ours(Family::Packet, Kind::Packet)),
    ]);
}

#[test]
fn a_family_of_ours_with_a_type_it_does_not_have_is_ours_without_a_type() {
    assert_owners(&[
        ((AF_AX25, SOCK_PACKET, 0), without_a_type(Family::Ax25)),
        ((AF_AX25, 0, 0), without_a_type(Family::Ax25)),
        ((AF_AX25, 12, 0), without_a_type(Family::Ax25)),
        ((AF_NETROM, SOCK_DGRAM, 0), without_a_type(Family::Netrom)),
        ((AF_NETROM, SOCK_RAW, 0), without_a_type(Family::Netrom)),
        ((AF_ROSE, SOCK_DGRAM, 0), without_a_type(Family::Rose)),
        ((AF_ROSE, SOCK_RAW, 0), without_a_type(Family::Rose)),
    ]);
}

#[test]
fn a_family_of_ours_is_ours_whatever_its_protocol() {
    assert_owners(&[
        ((AF_AX25, SOCK_SEQPACKET, 0xcc), ours(Family::Ax25, Kind::Seqpacket)),
        ((AF_AX25, SOCK_RAW, -1), ours(Family::Ax25, Kind::Raw)),
        ((AF_AX25, SOCK_DGRAM, 256), ours(Family::Ax25, Kind::Dgram)),
        ((AF_NETROM, SOCK_SEQPACKET, 1), ours(Family::Netrom, Kind::Seqpacket)),
        ((AF_ROSE, SOCK_SEQPACKET, 1), ours(Family::Rose, Kind::Seqpacket)),
    ]);
}

#[test]
fn a_packet_socket_for_ax25_frames_is_ours() {
    assert_owners(&[
        ((AF_PACKET, SOCK_PACKET, ETH_P_AX25), ours(Family::Packet, Kind::Packet)),
        ((AF_PACKET, SOCK_RAW, ETH_P_AX25), ours(Family::Packet, Kind::Raw)),
        ((AF_PACKET, SOCK_DGRAM, ETH_P_AX25), ours(Family::Packet, Kind::Dgram)),
        ((AF_PACKET, SOCK_PACKET, ETH_P_ALL), ours(Family::Packet, Kind::Packet)),
    ]);
}

#[test]
fn any_other_packet_socket_is_the_kernels() {
    assert_owners(&[
        ((AF_PACKET, SOCK_RAW, ETH_P_ALL), Owner::Kernel),
        ((AF_PACKET, SOCK_DGRAM, ETH_P_ALL), Owner::Kernel),
        ((AF_PACKET, SOCK_RAW, ETH_P_IP), Owner::Kernel),
        ((AF_PACKET, SOCK_PACKET, ETH_P_IP), Owner::Kernel),
        ((AF_PACKET, SOCK_SEQPACKET, ETH_P_AX25), Owner::Kernel),
        ((AF_PACKET, SOCK_STREAM, ETH_P_AX25), Owner::Kernel),
        ((AF_PACKET, SOCK_PACKET, 0x0002), Owner::Kernel),
        ((AF_PACKET, SOCK_PACKET, 0), Owner::Kernel),
    ]);
}

#[test]
fn any_other_family_is_the_kernels() {
    assert_owners(&[
        ((AF_UNIX, SOCK_SEQPACKET, 0), Owner::Kernel),
        ((AF_INET, SOCK_STREAM, 0), Owner::Kernel),
        ((AF_INET6, SOCK_DGRAM, 0), Owner::Kernel),
        ((0, SOCK_SEQPACKET, 0), Owner::Kernel),
        ((-1, SOCK_SEQPACKET, 0), Owner::Kernel),
    ]);
}
