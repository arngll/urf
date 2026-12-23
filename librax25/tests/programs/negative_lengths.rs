// SPDX-License-Identifier: ISC

use rax25_testkit::program::Linking;
use rax25_testkit::script::{Lsockemud, Socket};
use rax25_wire::{Call, Family, Kind, Reply, Request};

use crate::SOURCES;

const KZ2X_1: [u8; 16] = [
    0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x62, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

fn addresses_program(linking: Linking) {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("negative_lengths.c", linking).start(lsockemud.path(), &[]);
    let ours = Socket::new(Family::Ax25, Kind::Seqpacket);
    for message in [&b"one"[..], b"two", b"three", b"four"] {
        ours.offer(message, None);
    }
    let made = Request::Socket { domain: 3, kind: 5, protocol: 0 };
    let done = Reply::Done { result: 0, data: Vec::new() };
    lsockemud.asked(made).alone().attaching(&done, &ours.program);
    let peer = Reply::Done { result: 0, data: KZ2X_1.to_vec() };
    lsockemud.asked(Request::Call(Call::GetPeerName)).about(&ours.name).reply(&peer);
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
