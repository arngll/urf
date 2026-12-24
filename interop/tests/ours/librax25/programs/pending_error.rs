// SPDX-License-Identifier: ISC

use std::path::Path;

use rax25_testkit::program::{Linking, Running};
use rax25_testkit::script::{Lsockemud, Socket};
use rax25_wire::{Call, Family, Kind, Reply, Request};

use crate::librax25::programs::SOURCES;

struct Script {
    lsockemud: Lsockemud,
    ours: Socket,
}

fn done(data: &[u8]) -> Reply {
    Reply::Done { result: 0, data: data.to_vec() }
}

fn failed(errno: i32) -> Reply {
    Reply::Failed { errno }
}

impl Script {
    fn start(linking: Linking, mode: &str, waiting: &[&[u8]]) -> (Self, Running) {
        let lsockemud = Lsockemud::listen();
        let program = SOURCES.build("pending_error.c", linking);
        let running = program.start(lsockemud.path(), &[Path::new(mode)]);
        let ours = Socket::new(Family::Ax25, Kind::Seqpacket);
        for message in waiting {
            ours.offer(message, None);
        }
        let made = Request::Socket { domain: 3, kind: 5, protocol: 0 };
        lsockemud.asked(made).alone().attaching(&done(&[]), &ours.program);
        (Self { lsockemud, ours }, running)
    }

    fn answers_an_empty_read(&self, errno: i32) {
        self.lsockemud.asked_an_empty_read(false).about(&self.ours.name).reply(&failed(errno));
    }

    fn is_told_the_error(&self, errno: i32) {
        let set = Request::Call(Call::SetError { errno });
        self.lsockemud.asked(set).about(&self.ours.name).reply(&done(&[]));
    }

    fn answers_what_error_is_pending(&self, errno: i32) {
        let asked = Request::Call(Call::GetSockOpt { level: 1, name: 4, length: 4 });
        let reply = done(&errno.to_ne_bytes());
        self.lsockemud.asked(asked).about(&self.ours.name).reply(&reply);
    }
}

fn ended_program(linking: Linking) {
    let (script, program) = Script::start(linking, "ended", &[b"one", b"", b"", b""]);
    script.answers_an_empty_read(libc::ETIMEDOUT);
    script.is_told_the_error(libc::ETIMEDOUT);
    script.answers_an_empty_read(libc::ENOTCONN);
    script.answers_what_error_is_pending(libc::ETIMEDOUT);
    script.answers_an_empty_read(libc::ENOTCONN);
    script.answers_what_error_is_pending(0);
    let expected = "socket: descriptor EDOM\n\
                    recvmmsg: 1 EDOM\n\
                    recvmmsg: -1 ETIMEDOUT\n\
                    recvmmsg: -1 ENOTCONN\n";
    assert_eq!(program.output(), expected);
    script.lsockemud.heard_nothing();
}

#[test]
fn an_error_after_the_first_message_of_recvmmsg_is_what_the_next_recvmmsg_returns() {
    ended_program(Linking::Linked);
}

#[test]
fn an_error_after_the_first_message_of_recvmmsg_preloaded_is_what_the_next_returns() {
    ended_program(Linking::Preloaded);
}

#[test]
fn an_error_after_the_first_message_of_recvmmsg_linked_statically_is_what_the_next_returns() {
    ended_program(Linking::Static);
}

#[test]
fn a_second_message_that_is_invalid_is_what_the_next_recvmmsg_to_find_no_message_returns() {
    let (script, program) = Script::start(Linking::Linked, "invalid", &[b"one"]);
    script.is_told_the_error(libc::EINVAL);
    script.answers_what_error_is_pending(libc::EINVAL);
    script.answers_what_error_is_pending(0);
    let expected = "socket: descriptor EDOM\n\
                    recvmmsg: 1 EDOM\n\
                    recvmmsg: -1 EINVAL\n\
                    recvmmsg: -1 EAGAIN\n";
    assert_eq!(program.output(), expected);
    script.lsockemud.heard_nothing();
}

#[test]
fn a_recvmmsg_that_finds_fewer_messages_than_asked_for_leaves_no_error() {
    let (script, program) = Script::start(Linking::Linked, "fewer", &[b"one"]);
    script.answers_what_error_is_pending(0);
    script.answers_what_error_is_pending(0);
    let expected = "socket: descriptor EDOM\n\
                    recvmmsg: 1 EDOM\n\
                    recvmmsg: -1 EAGAIN\n\
                    recvmmsg: -1 EAGAIN\n";
    assert_eq!(program.output(), expected);
    script.lsockemud.heard_nothing();
}
