// SPDX-License-Identifier: ISC

use std::path::Path;

use rax25_testkit::program::Linking;

use crate::librax25::programs::SOURCES;

fn received(arguments: &[&Path], linking: Linking) -> String {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("lsockemud.sock");
    let program = SOURCES.build("two_descriptors.c", linking);
    program.start(&missing, arguments).output()
}

fn assert_received_with(arguments: &[&Path], expected: &str) {
    assert_eq!(received(arguments, Linking::NotLinked), expected, "without librax25");
    assert_eq!(received(arguments, Linking::Preloaded), expected, "with librax25 preloaded");
}

fn assert_received(call: &str, expected: &str) {
    assert_received_with(&[Path::new(call)], expected);
}

#[test]
fn recv_leaves_neither_of_two_descriptors_sent_on_an_ordinary_socket_open() {
    assert_received("recv", "sendmsg: 1 EDOM\nrecv: 1 EDOM\n  descriptors gained: 0\n");
}

#[test]
fn recvfrom_leaves_neither_of_two_descriptors_sent_on_an_ordinary_socket_open() {
    assert_received("recvfrom", "sendmsg: 1 EDOM\nrecvfrom: 1 EDOM\n  descriptors gained: 0\n");
}

#[test]
fn read_leaves_neither_of_two_descriptors_sent_on_an_ordinary_socket_open() {
    assert_received("read", "sendmsg: 1 EDOM\nread: 1 EDOM\n  descriptors gained: 0\n");
}

#[test]
fn recvmsg_gives_the_caller_both_descriptors_sent_on_an_ordinary_socket() {
    let expected = "sendmsg: 1 EDOM\n\
                    recvmsg: 1 EDOM\n\
                    \x20 truncated: 0\n\
                    \x20 SCM_RIGHTS: 2 descriptors\n\
                    \x20 descriptors gained: 2\n";
    assert_received("recvmsg", expected);
}

#[test]
fn recvmmsg_gives_the_caller_both_descriptors_sent_on_an_ordinary_socket() {
    let expected = "sendmsg: 1 EDOM\n\
                    recvmmsg: 1 EDOM\n\
                    \x20 truncated: 0\n\
                    \x20 SCM_RIGHTS: 2 descriptors\n\
                    \x20 descriptors gained: 2\n";
    assert_received("recvmmsg", expected);
}

#[test]
fn recv_on_an_ordinary_socket_with_so_passpidfd_leaves_no_descriptor_for_the_sender_open() {
    let expected = "setsockopt(SO_PASSPIDFD): 0 EDOM\n\
                    send: 1 EDOM\n\
                    recv: 1 EDOM\n\
                    \x20 descriptors gained: 0\n";
    assert_received_with(&[Path::new("recv"), Path::new("pidfd")], expected);
}
