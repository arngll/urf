// SPDX-License-Identifier: ISC

use crate::option::{Access, Answerer, answerer};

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

fn assert_answerers(access: Access, cases: &[((i32, i32), Answerer)]) {
    for &((level, name), expected) in cases {
        assert_eq!(answerer(access, level, name), expected, "{access:?} ({level}, {name})");
    }
}

#[test]
fn each_familys_own_level_is_answered_by_lsockemud_both_ways() {
    for access in [Access::Set, Access::Get] {
        assert_answerers(
            access,
            &[
                ((SOL_AX25, AX25_WINDOW), Answerer::Lsockemud),
                ((SOL_AX25, AX25_PIDINCL), Answerer::Lsockemud),
                ((SOL_AX25, SO_BINDTODEVICE), Answerer::Lsockemud),
                ((SOL_NETROM, NETROM_T1), Answerer::Lsockemud),
                ((SOL_ROSE, ROSE_DEFER), Answerer::Lsockemud),
                ((SOL_PACKET, PACKET_ADD_MEMBERSHIP), Answerer::Lsockemud),
            ],
        );
    }
}

#[test]
fn a_level_that_is_not_sol_socket_is_answered_by_lsockemud_as_the_kernel_gave_it_to_the_protocol() {
    for access in [Access::Set, Access::Get] {
        assert_answerers(
            access,
            &[
                ((SOL_TCP, 1), Answerer::Lsockemud),
                ((0, 1), Answerer::Lsockemud),
                ((-1, 0), Answerer::Lsockemud),
            ],
        );
    }
}

#[test]
fn getsockopt_of_the_five_that_describe_the_socket_is_answered_by_lsockemud() {
    assert_answerers(
        Access::Get,
        &[
            ((SOL_SOCKET, SO_ERROR), Answerer::Lsockemud),
            ((SOL_SOCKET, SO_TYPE), Answerer::Lsockemud),
            ((SOL_SOCKET, SO_DOMAIN), Answerer::Lsockemud),
            ((SOL_SOCKET, SO_PROTOCOL), Answerer::Lsockemud),
            ((SOL_SOCKET, SO_ACCEPTCONN), Answerer::Lsockemud),
        ],
    );
}

#[test]
fn setsockopt_at_sol_socket_is_answered_by_the_pair_even_of_the_five() {
    assert_answerers(
        Access::Set,
        &[
            ((SOL_SOCKET, SO_ERROR), Answerer::Pair),
            ((SOL_SOCKET, SO_TYPE), Answerer::Pair),
            ((SOL_SOCKET, SO_DOMAIN), Answerer::Pair),
            ((SOL_SOCKET, SO_PROTOCOL), Answerer::Pair),
            ((SOL_SOCKET, SO_ACCEPTCONN), Answerer::Pair),
        ],
    );
}

#[test]
fn every_other_sol_socket_option_is_answered_by_the_pair_both_ways() {
    for access in [Access::Set, Access::Get] {
        assert_answerers(
            access,
            &[
                ((SOL_SOCKET, SO_DEBUG), Answerer::Pair),
                ((SOL_SOCKET, SO_SNDBUF), Answerer::Pair),
                ((SOL_SOCKET, SO_RCVBUF), Answerer::Pair),
                ((SOL_SOCKET, SO_LINGER), Answerer::Pair),
                ((SOL_SOCKET, SO_RCVTIMEO), Answerer::Pair),
                ((SOL_SOCKET, SO_SNDTIMEO), Answerer::Pair),
                ((SOL_SOCKET, SO_BINDTODEVICE), Answerer::Pair),
                ((SOL_SOCKET, 0), Answerer::Pair),
                ((SOL_SOCKET, -1), Answerer::Pair),
            ],
        );
    }
}
