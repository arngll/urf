// SPDX-License-Identifier: ISC

use std::os::fd::AsFd;
use std::path::Path;

use rax25_testkit::program::{Linking, Running};
use rax25_testkit::script::{Lsockemud, Socket, text};
use rax25_wire::{Call, Family, Kind, Reply, Request};

use crate::librax25::programs::SOURCES;

const KZ2X_1: [u8; 16] = [
    0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x62, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
const SIOCAX25GETINFO: u64 = 0x89ed;
const WINDOW: [u8; 4] = [4, 0, 0, 0];
const LISTENS: [u8; 4] = [1, 0, 0, 0];

struct Script {
    lsockemud: Lsockemud,
    ours: Socket,
}

fn done(data: &[u8]) -> Reply {
    Reply::Done { result: 0, data: data.to_vec() }
}

impl Script {
    fn start(linking: Linking, mode: &str) -> (Self, Running) {
        let lsockemud = Lsockemud::listen();
        let program = SOURCES.build("handlers.c", linking);
        let running = program.start(lsockemud.path(), &[Path::new(mode)]);
        let ours = Socket::new(Family::Ax25, Kind::Seqpacket);
        let made = Request::Socket { domain: 3, kind: 5, protocol: 0 };
        lsockemud.asked(made).alone().attaching(&done(&[]), &ours.program);
        (Self { lsockemud, ours }, running)
    }

    fn answers(&self, call: Call, reply: &Reply) {
        self.lsockemud.asked(Request::Call(call)).about(&self.ours.name).reply(reply);
    }

    fn answers_who_the_peer_is(&self) {
        self.answers(Call::GetPeerName, &done(&KZ2X_1));
    }

    fn answers_that_it_listens(&self) {
        self.answers(Call::GetSockOpt { level: 1, name: 30, length: 4 }, &done(&LISTENS));
    }

    fn answers_sent(&self, payload: &[u8]) {
        let sent = Call::SendTo { flags: 0, address: KZ2X_1.to_vec(), payload: payload.to_vec() };
        let length = i64::try_from(payload.len()).unwrap();
        self.answers(sent, &Reply::Done { result: length, data: Vec::new() });
    }
}

fn names_and_options_allocate_nothing(linking: Linking) {
    let (script, program) = Script::start(linking, "names");
    let address = KZ2X_1.to_vec();
    script.answers(Call::Bind { address: address.clone() }, &done(&[]));
    script.answers(Call::Listen { backlog: 5 }, &done(&[]));
    script.answers(Call::GetSockName, &done(&KZ2X_1));
    script.answers_who_the_peer_is();
    script.answers(Call::SetSockOpt { level: 257, name: 1, value: WINDOW.to_vec() }, &done(&[]));
    script.answers(Call::GetSockOpt { level: 257, name: 1, length: 4 }, &done(&WINDOW));
    let info = Call::Ioctl { request: SIOCAX25GETINFO, argument: Vec::new() };
    script.answers(info, &done(&[7; 76]));
    let refused = Reply::Failed { errno: 111 };
    let blocking = Call::Connect { nonblocking: false, address: address.clone() };
    script.answers(blocking, &refused);
    script.answers(Call::Connect { nonblocking: true, address }, &refused);
    let accepted = text("N0CALL\n");
    script.ours.offer(&KZ2X_1, Some(accepted.as_fd()));
    script.answers_that_it_listens();
    let open = Request::Open { path: b"/proc/net/ax25".to_vec() };
    script.lsockemud.asked(open).alone().attaching(&done(&[]), text("none\n"));
    let expected = "socket: descriptor EDOM\n\
                    bind: done EDOM, 0 allocations\n\
                    listen: done EDOM, 0 allocations\n\
                    getsockname: done EDOM, 0 allocations\n\
                    getpeername: done EDOM, 0 allocations\n\
                    setsockopt: done EDOM, 0 allocations\n\
                    getsockopt: done EDOM, 0 allocations\n\
                    ioctl: done EDOM, 0 allocations\n\
                    connect: -1 ECONNREFUSED, 0 allocations\n\
                    fcntl: done EDOM, 0 allocations\n\
                    connect: -1 ECONNREFUSED, 0 allocations\n\
                    fcntl: done EDOM, 0 allocations\n\
                    accept: done EDOM, 0 allocations\n\
                    open: done EDOM, 0 allocations\n";
    assert_eq!(program.output(), expected);
}

#[test]
fn the_calls_a_handler_may_make_about_names_and_options_allocate_nothing() {
    names_and_options_allocate_nothing(Linking::Linked);
}

#[test]
fn the_calls_a_handler_may_make_about_names_and_options_preloaded_allocate_nothing() {
    names_and_options_allocate_nothing(Linking::Preloaded);
}

fn data_calls_allocate_nothing(linking: Linking) {
    let (script, program) = Script::start(linking, "data");
    for message in [b"one", b"two", b"six", b"ten"] {
        script.ours.offer(message, None);
    }
    script.ours.offer(b"three", None);
    script.ours.offer(b"four", None);
    script.ours.offer(b"five", None);
    script.ours.offer(b"seven", None);
    script.answers_sent(b"hi");
    for payload in [&b"abc"[..], b"abcdefghijklmnopqrst"] {
        script.answers_sent(payload);
        script.answers_sent(payload);
    }
    for _ in 0..6 {
        script.answers_who_the_peer_is();
    }
    script.answers(Call::Shutdown { how: 1 }, &done(&[]));
    let expected = "socket: descriptor EDOM\n\
                    sendto: done EDOM, 0 allocations\n\
                    sendmsg: done EDOM, 0 allocations\n\
                    sendmmsg: done EDOM, 0 allocations\n\
                    \x20 length: 3\n\
                    sendmsg: done EDOM, 0 allocations\n\
                    sendmmsg: done EDOM, 0 allocations\n\
                    \x20 length: 20\n\
                    read: done EDOM, 0 allocations\n\
                    recv: done EDOM, 0 allocations\n\
                    recvfrom: done EDOM, 0 allocations\n\
                    recvmsg: done EDOM, 0 allocations\n\
                    recvmmsg: done EDOM, 0 allocations\n\
                    \x20 lengths: 5 4\n\
                    recvmmsg(no wait): 1 EDOM\n\
                    recvmmsg(-1 ns): -1 EINVAL\n\
                    recvmmsg(MSG_WAITFORONE): 1 EDOM\n\
                    shutdown: done EDOM, 0 allocations\n";
    assert_eq!(program.output(), expected);
}

#[test]
fn the_calls_a_handler_may_make_to_send_and_receive_allocate_nothing() {
    data_calls_allocate_nothing(Linking::Linked);
}

#[test]
fn the_calls_a_handler_may_make_to_send_and_receive_preloaded_allocate_nothing() {
    data_calls_allocate_nothing(Linking::Preloaded);
}

#[test]
fn a_handler_that_jumps_out_of_a_call_leaves_no_memory_and_at_most_the_request_open() {
    let (script, mut program) = Script::start(Linking::Linked, "jumps");
    script.answers_that_it_listens();
    let mut printed = "socket: descriptor EDOM\naccept\n".to_owned();
    program.printed(&printed);
    program.signal_asleep(libc::SIGUSR1);
    printed.push_str("  left with 0 allocations held, 0 descriptors gained\nrecvmmsg\n");
    program.printed(&printed);
    program.signal_asleep(libc::SIGUSR1);
    printed.push_str("  left with 0 allocations held, 0 descriptors gained\nbind\n");
    program.printed(&printed);
    let bind = Request::Call(Call::Bind { address: KZ2X_1.to_vec() });
    let unanswered = script.lsockemud.asked(bind).about(&script.ours.name);
    program.signal_asleep(libc::SIGUSR1);
    script.answers(Call::Listen { backlog: 5 }, &done(&[]));
    printed.push_str("  left with 0 allocations held, 1 descriptors gained\nlisten: 0 EDOM\n");
    assert_eq!(program.output(), printed);
    drop(unanswered);
}

#[test]
fn memory_the_program_may_not_use_is_efault_as_in_the_kernels_calls() {
    let (script, program) = Script::start(Linking::Linked, "unreadable");
    script.answers(Call::GetSockName, &done(&KZ2X_1));
    let expected = "socket: descriptor EDOM\n\
                    getsockname: -1 EFAULT\n\
                    bind: -1 EFAULT\n\
                    setsockopt: -1 EFAULT\n\
                    sendto: -1 EFAULT\n\
                    sendmsg: -1 EFAULT\n";
    assert_eq!(program.output(), expected);
}
