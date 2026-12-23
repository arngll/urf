// SPDX-License-Identifier: ISC

use std::path::Path;

use crate::program::{Linking, Program};

fn received(call: &str, linking: Linking) -> String {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("lsockemud.sock");
    let program = Program::build("two_descriptors.c", linking);
    program.start(&missing, &[Path::new(call)]).output()
}

fn assert_received(call: &str, expected: &str) {
    assert_eq!(received(call, Linking::NotLinked), expected, "without librax25");
    assert_eq!(received(call, Linking::Preloaded), expected, "with librax25 preloaded");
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
