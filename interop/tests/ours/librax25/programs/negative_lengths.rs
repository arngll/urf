// SPDX-License-Identifier: ISC

use rax25_testkit::program::Linking;
use rax25_testkit::script::{Lsockemud, Socket};
use rax25_wire::{Call, Family, Kind, Reply, Request};

use crate::librax25::programs::SOURCES;

const KZ2X_1: [u8; 16] = [
    0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x62, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

fn done(data: &[u8]) -> Reply {
    Reply::Done { result: 0, data: data.to_vec() }
}

fn made() -> Request {
    Request::Socket { domain: 3, kind: 5, protocol: 0 }
}

fn addresses_program(linking: Linking) {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("negative_lengths.c", linking).start(lsockemud.path(), &[]);
    let ours = Socket::new(Family::Ax25, Kind::Seqpacket);
    for message in [&b"one"[..], b"two", b"three", b"four"] {
        ours.offer(message, None);
    }
    lsockemud.asked(made()).alone().attaching(&done(&[]), &ours.program);
    let peer = Request::Call(Call::GetPeerName);
    lsockemud.asked(peer).about(&ours.name).reply(&done(&KZ2X_1));
    let expected = "socket: descriptor EDOM\n\
                    recvmsg: -1 EINVAL\n\
                    recv: 3 EDOM\n\
                    \x20 | one\n\
                    recvmsg(no name): 3 EDOM\n\
                    recvmmsg: -1 EINVAL\n\
                    recv: 5 EDOM\n\
                    \x20 | three\n\
                    recvfrom: -1 EINVAL\n\
                    recv: -1 EAGAIN\n\
                    sendmsg: -1 EINVAL\n\
                    sendto: -1 EINVAL\n";
    assert_eq!(program.output(), expected);
    lsockemud.heard_nothing();
}

#[test]
fn a_negative_address_length_is_einval_and_only_recvfrom_takes_the_message() {
    addresses_program(Linking::Linked);
}

#[test]
fn a_negative_address_length_preloaded_is_einval_and_only_recvfrom_takes_the_message() {
    addresses_program(Linking::Preloaded);
}

#[test]
fn a_negative_address_length_linked_statically_is_einval_and_only_recvfrom_takes_the_message() {
    addresses_program(Linking::Static);
}

fn options_program(linking: Linking) {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("negative_option_lengths.c", linking).start(lsockemud.path(), &[]);
    let ours = Socket::new(Family::Ax25, Kind::Seqpacket);
    lsockemud.asked(made()).alone().attaching(&done(&[]), &ours.program);
    for (level, name) in [(257, 1), (1, 4)] {
        let option = Request::Call(Call::GetSockOpt { level, name, length: u32::MAX });
        lsockemud.asked(option).about(&ours.name).reply(&Reply::Failed { errno: libc::EINVAL });
    }
    let expected = "socket: descriptor EDOM\n\
                    setsockopt(SOL_AX25, AX25_WINDOW): -1 EINVAL\n\
                    setsockopt(SOL_AX25, AX25_WINDOW, NULL): -1 EINVAL\n\
                    setsockopt(SOL_SOCKET, SO_RCVBUF): -1 EINVAL\n\
                    getsockopt(SOL_AX25, AX25_WINDOW): -1 EINVAL\n\
                    getsockopt(SOL_SOCKET, SO_ERROR): -1 EINVAL\n";
    assert_eq!(program.output(), expected);
    lsockemud.heard_nothing();
}

#[test]
fn a_negative_option_length_is_einval_and_setsockopt_asks_lsockemud_nothing() {
    options_program(Linking::Linked);
}

#[test]
fn a_negative_option_length_preloaded_is_einval_and_setsockopt_asks_lsockemud_nothing() {
    options_program(Linking::Preloaded);
}

#[test]
fn a_negative_option_length_linked_statically_is_einval_and_setsockopt_asks_nothing() {
    options_program(Linking::Static);
}
