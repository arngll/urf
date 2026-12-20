// SPDX-License-Identifier: ISC

use crate::option::{Access, Layer, layer};

const SOL_SOCKET: i32 = 1;
const SOL_TCP: i32 = 6;
const SOL_AX25: i32 = 257;
const SOL_NETROM: i32 = 259;
const SOL_ROSE: i32 = 260;
const SOL_PACKET: i32 = 263;

const SO_DEBUG: i32 = 1;
const SO_TYPE: i32 = 3;
const SO_ERROR: i32 = 4;
const SO_SNDBUF: i32 = 7;
const SO_RCVBUF: i32 = 8;
const SO_LINGER: i32 = 13;
const SO_RCVTIMEO: i32 = 20;
const SO_SNDTIMEO: i32 = 21;
const SO_BINDTODEVICE: i32 = 25;
const SO_ACCEPTCONN: i32 = 30;
const SO_PROTOCOL: i32 = 38;
const SO_DOMAIN: i32 = 39;

const AX25_WINDOW: i32 = 1;
const AX25_PIDINCL: i32 = 8;
const NETROM_T1: i32 = 1;
const ROSE_DEFER: i32 = 1;
const PACKET_ADD_MEMBERSHIP: i32 = 1;

fn assert_layers(access: Access, cases: &[((i32, i32), Layer)]) {
    for &((level, name), expected) in cases {
        assert_eq!(layer(access, level, name), expected, "{access:?} ({level}, {name})");
    }
}

#[test]
fn each_familys_own_level_is_the_protocols_both_ways() {
    for access in [Access::Set, Access::Get] {
        assert_layers(
            access,
            &[
                ((SOL_AX25, AX25_WINDOW), Layer::Protocol),
                ((SOL_AX25, AX25_PIDINCL), Layer::Protocol),
                ((SOL_AX25, SO_BINDTODEVICE), Layer::Protocol),
                ((SOL_NETROM, NETROM_T1), Layer::Protocol),
                ((SOL_ROSE, ROSE_DEFER), Layer::Protocol),
                ((SOL_PACKET, PACKET_ADD_MEMBERSHIP), Layer::Protocol),
            ],
        );
    }
}

#[test]
fn a_level_that_is_not_sol_socket_is_given_to_the_protocol_as_the_kernel_gave_it() {
    for access in [Access::Set, Access::Get] {
        assert_layers(
            access,
            &[
                ((SOL_TCP, 1), Layer::Protocol),
                ((0, 1), Layer::Protocol),
                ((-1, 0), Layer::Protocol),
            ],
        );
    }
}

#[test]
fn getsockopt_of_the_five_that_describe_the_socket_is_the_protocols() {
    assert_layers(
        Access::Get,
        &[
            ((SOL_SOCKET, SO_ERROR), Layer::Protocol),
            ((SOL_SOCKET, SO_TYPE), Layer::Protocol),
            ((SOL_SOCKET, SO_DOMAIN), Layer::Protocol),
            ((SOL_SOCKET, SO_PROTOCOL), Layer::Protocol),
            ((SOL_SOCKET, SO_ACCEPTCONN), Layer::Protocol),
        ],
    );
}

#[test]
fn setsockopt_at_sol_socket_is_the_real_sockets_even_of_the_five() {
    assert_layers(
        Access::Set,
        &[
            ((SOL_SOCKET, SO_ERROR), Layer::Socket),
            ((SOL_SOCKET, SO_TYPE), Layer::Socket),
            ((SOL_SOCKET, SO_DOMAIN), Layer::Socket),
            ((SOL_SOCKET, SO_PROTOCOL), Layer::Socket),
            ((SOL_SOCKET, SO_ACCEPTCONN), Layer::Socket),
        ],
    );
}

#[test]
fn every_other_sol_socket_option_is_the_real_sockets_both_ways() {
    for access in [Access::Set, Access::Get] {
        assert_layers(
            access,
            &[
                ((SOL_SOCKET, SO_DEBUG), Layer::Socket),
                ((SOL_SOCKET, SO_SNDBUF), Layer::Socket),
                ((SOL_SOCKET, SO_RCVBUF), Layer::Socket),
                ((SOL_SOCKET, SO_LINGER), Layer::Socket),
                ((SOL_SOCKET, SO_RCVTIMEO), Layer::Socket),
                ((SOL_SOCKET, SO_SNDTIMEO), Layer::Socket),
                ((SOL_SOCKET, SO_BINDTODEVICE), Layer::Socket),
                ((SOL_SOCKET, 0), Layer::Socket),
                ((SOL_SOCKET, -1), Layer::Socket),
            ],
        );
    }
}
