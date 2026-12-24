// SPDX-License-Identifier: ISC

use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;
use std::thread;
use std::time::Duration;

use rax25_testkit::program::{Linking, Running};
use rax25_testkit::script::{Asked, Lsockemud, Socket, text};
use rax25_wire::{Call, Family, Kind, Reply, Request};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType};

use crate::librax25::programs::SOURCES;

const KZ2X_1: [u8; 16] = [
    0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x62, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
const KZ2X_2: [u8; 16] = [
    0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x64, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
const FILLER: [u8; 1] = [0];

fn socket(domain: i32, kind: i32, protocol: i32) -> Request {
    Request::Socket { domain, kind, protocol }
}

fn call(call: Call) -> Request {
    Request::Call(call)
}

fn done() -> Reply {
    Reply::Done { result: 0, data: Vec::new() }
}

fn done_with(data: &[u8]) -> Reply {
    Reply::Done { result: 0, data: data.to_vec() }
}

fn failed(errno: i32) -> Reply {
    Reply::Failed { errno }
}

fn filled(lsockemud: &Lsockemud, socket: &Socket) -> Asked {
    lsockemud.until_connected();
    assert!(!socket.writable(), "the socket still takes messages after the fill");
    let filler = socket.waiting();
    assert_eq!(filler, vec![FILLER.to_vec(); filler.len()]);
    let count = u32::try_from(filler.len()).unwrap();
    lsockemud.asked(call(Call::Filled { count })).about(&socket.name)
}

fn socket_program(linking: Linking) {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("socket.c", linking).start(lsockemud.path(), &[]);
    let plain = Socket::new(Family::Ax25, Kind::Seqpacket);
    lsockemud.asked(socket(3, 5, 0)).alone().attaching(&done(), &plain.program);
    let flagged = Socket::new(Family::Ax25, Kind::Seqpacket);
    lsockemud.asked(socket(3, 0x80805, 0)).alone().attaching(&done(), &flagged.program);
    let netrom = Socket::new(Family::Netrom, Kind::Seqpacket);
    lsockemud.asked(socket(6, 0x80005, 0)).alone().attaching(&done(), &netrom.program);
    let rose = Socket::new(Family::Rose, Kind::Seqpacket);
    lsockemud.asked(socket(11, 0x805, 0)).alone().attaching(&done(), &rose.program);
    lsockemud.asked(socket(17, 10, 0x0200)).alone().reply(&done());
    lsockemud.asked(socket(3, 1, 0)).alone().reply(&failed(94));
    let expected = format!(
        "socket(AF_INET, SOCK_DGRAM, 0): descriptor EDOM\n\
         socket(AF_AX25, SOCK_SEQPACKET, 0): descriptor EDOM\n\
         \x20 name: @{}\n\
         \x20 close-on-exec: 0\n\
         \x20 non-blocking: 0\n\
         socket(AF_AX25, SOCK_SEQPACKET | SOCK_CLOEXEC | SOCK_NONBLOCK, 0): descriptor EDOM\n\
         \x20 name: @{}\n\
         \x20 close-on-exec: 1\n\
         \x20 non-blocking: 1\n\
         socket(AF_NETROM, SOCK_SEQPACKET | SOCK_CLOEXEC, 0): descriptor EDOM\n\
         \x20 name: @{}\n\
         \x20 close-on-exec: 1\n\
         \x20 non-blocking: 0\n\
         socket(AF_ROSE, SOCK_SEQPACKET | SOCK_NONBLOCK, 0): descriptor EDOM\n\
         \x20 name: @{}\n\
         \x20 close-on-exec: 0\n\
         \x20 non-blocking: 1\n\
         socket(AF_PACKET, SOCK_PACKET, htons(ETH_P_AX25)): -1 EMFILE\n\
         socket(AF_AX25, SOCK_STREAM, 0): -1 ESOCKTNOSUPPORT\n",
        plain.name, flagged.name, netrom.name, rose.name
    );
    assert_eq!(program.output(), expected);
    lsockemud.heard_nothing();
}

#[test]
fn socket_of_ours_is_the_descriptor_lsockemud_attached_with_the_flags_the_type_asked_for() {
    socket_program(Linking::Linked);
}

#[test]
fn socket_preloaded_is_the_descriptor_lsockemud_attached() {
    socket_program(Linking::Preloaded);
}

#[test]
fn socket_linked_statically_is_the_descriptor_lsockemud_attached() {
    socket_program(Linking::Static);
}

fn forwarded_program(linking: Linking) {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("forwarded.c", linking).start(lsockemud.path(), &[]);
    let ours = Socket::new(Family::Ax25, Kind::Seqpacket);
    let name = ours.name.as_str();
    lsockemud.asked(socket(3, 5, 0)).alone().attaching(&done(), &ours.program);
    let bind = call(Call::Bind { address: KZ2X_1.to_vec() });
    lsockemud.asked(bind.clone()).about(name).reply(&done());
    lsockemud.asked(bind).about(name).reply(&failed(22));
    let connect = call(Call::Connect { nonblocking: false, address: KZ2X_2.to_vec() });
    lsockemud.asked(connect).about(name).reply(&done());
    lsockemud.asked(call(Call::Listen { backlog: 5 })).about(name).reply(&failed(95));
    lsockemud.asked(call(Call::GetSockName)).about(name).reply(&done_with(&KZ2X_1));
    lsockemud.asked(call(Call::GetSockName)).about(name).reply(&done_with(&KZ2X_1));
    lsockemud.asked(call(Call::GetPeerName)).about(name).reply(&done_with(&KZ2X_2));
    let window = call(Call::SetSockOpt { level: 257, name: 1, value: vec![4, 0, 0, 0] });
    lsockemud.asked(window).about(name).reply(&done());
    let t1 = call(Call::GetSockOpt { level: 257, name: 2, length: 4 });
    lsockemud.asked(t1).about(name).reply(&done_with(&[10, 0, 0, 0]));
    let t1_short = call(Call::GetSockOpt { level: 257, name: 2, length: 2 });
    lsockemud.asked(t1_short).about(name).reply(&done_with(&[10, 0, 0, 0]));
    let error = call(Call::GetSockOpt { level: 1, name: 4, length: 4 });
    lsockemud.asked(error).about(name).reply(&done_with(&[111, 0, 0, 0]));
    let domain = call(Call::GetSockOpt { level: 1, name: 39, length: 4 });
    lsockemud.asked(domain).about(name).reply(&done_with(&[3, 0, 0, 0]));
    lsockemud.asked(call(Call::Shutdown { how: 2 })).about(name).reply(&done());
    let nonblocking = call(Call::Connect { nonblocking: true, address: KZ2X_2.to_vec() });
    lsockemud.asked(nonblocking).about(name).reply(&Reply::Fill);
    filled(&lsockemud, &ours).reply(&failed(115));
    let expected = "socket: descriptor EDOM\n\
                    bind: 0 EDOM\n\
                    bind: -1 EINVAL\n\
                    connect: 0 EDOM\n\
                    listen: -1 EOPNOTSUPP\n\
                    getsockname: 0 EDOM\n\
                    \x20 length: 16\n\
                    \x20 buffer: 03 00 96 b4 64 b0 40 40 62 00 00 00 00 00 00 00 ee ee ee ee ee ee ee ee\n\
                    getsockname: 0 EDOM\n\
                    \x20 length: 16\n\
                    \x20 buffer: 03 00 96 b4 ee ee ee ee\n\
                    getpeername: 0 EDOM\n\
                    \x20 length: 16\n\
                    \x20 buffer: 03 00 96 b4 64 b0 40 40 64 00 00 00 00 00 00 00\n\
                    setsockopt(SOL_AX25, AX25_WINDOW): 0 EDOM\n\
                    setsockopt(SOL_SOCKET, SO_RCVTIMEO): 0 EDOM\n\
                    getsockopt(SOL_SOCKET, SO_RCVTIMEO): 0 EDOM\n\
                    \x20 timeout: 2 500000\n\
                    getsockopt(SOL_AX25, AX25_T1): 0 EDOM\n\
                    \x20 length: 4\n\
                    \x20 buffer: 0a 00 00 00 ee ee ee ee\n\
                    getsockopt(SOL_AX25, AX25_T1): 0 EDOM\n\
                    \x20 length: 4\n\
                    \x20 buffer: 0a 00 ee ee ee ee ee ee\n\
                    getsockopt(SOL_SOCKET, SO_ERROR): 0 EDOM\n\
                    \x20 length: 4\n\
                    \x20 buffer: 6f 00 00 00 ee ee ee ee\n\
                    getsockopt(SOL_SOCKET, SO_DOMAIN): 0 EDOM\n\
                    \x20 length: 4\n\
                    \x20 buffer: 03 00 00 00 ee ee ee ee\n\
                    shutdown: 0 EDOM\n\
                    fcntl: 0 EDOM\n\
                    connect: -1 EINPROGRESS\n";
    assert_eq!(program.output(), expected);
    lsockemud.heard_nothing();
}

#[test]
fn each_forwarded_call_sends_its_request_with_the_socket_and_returns_the_reply() {
    forwarded_program(Linking::Linked);
}

#[test]
fn each_forwarded_call_preloaded_sends_its_request_and_returns_the_reply() {
    forwarded_program(Linking::Preloaded);
}

#[test]
fn each_forwarded_call_linked_statically_sends_its_request_and_returns_the_reply() {
    forwarded_program(Linking::Static);
}

fn reply_length_program(linking: Linking) {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("reply_length.c", linking).start(lsockemud.path(), &[]);
    let ours = Socket::new(Family::Ax25, Kind::Seqpacket);
    lsockemud.asked(socket(3, 5, 0)).alone().attaching(&done(), &ours.program);
    let window = Call::GetSockOpt { level: 257, name: 1, length: 65_536 };
    for length in [4, 246, 247, 5000, 65_526, 65_527] {
        let data: Vec<u8> = (0..=250).cycle().take(length).collect();
        lsockemud.asked(call(window.clone())).about(&ours.name).reply(&done_with(&data));
    }
    let expected = "socket: descriptor EDOM\n\
         getsockopt: 0 EDOM\n  4 octets, 4 as sent, 0 allocated for the reply\n\
         getsockopt: 0 EDOM\n  246 octets, 246 as sent, 0 allocated for the reply\n\
         getsockopt: 0 EDOM\n  247 octets, 247 as sent, 0 allocated for the reply\n\
         getsockopt: 0 EDOM\n  5000 octets, 5000 as sent, 0 allocated for the reply\n\
         getsockopt: 0 EDOM\n  65526 octets, 65526 as sent, 0 allocated for the reply\n\
         getsockopt: -1 EPROTO\n  65536 octets, 0 as sent, 0 allocated for the reply\n";
    assert_eq!(program.output(), expected);
}

#[test]
fn a_reply_of_any_length_linked_is_read_without_allocating() {
    reply_length_program(Linking::Linked);
}

#[test]
fn a_reply_of_any_length_preloaded_is_read_without_allocating() {
    reply_length_program(Linking::Preloaded);
}

#[test]
fn a_reply_of_any_length_linked_statically_is_read_without_allocating() {
    reply_length_program(Linking::Static);
}

fn accept_program(linking: Linking) {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("accept.c", linking).start(lsockemud.path(), &[]);
    let listener = Socket::new(Family::Ax25, Kind::Seqpacket);
    let name = listener.name.as_str();
    let first = text("N0CALL\n");
    let second = text("G4KLX\n");
    listener.offer(&KZ2X_2, Some(first.as_fd()));
    listener.offer(&KZ2X_1, Some(second.as_fd()));
    listener.offer(&KZ2X_2, None);
    lsockemud.asked(socket(3, 5, 0)).alone().attaching(&done(), &listener.program);
    let acceptconn = call(Call::GetSockOpt { level: 1, name: 30, length: 4 });
    lsockemud.asked(acceptconn.clone()).about(name).reply(&done_with(&[0, 0, 0, 0]));
    lsockemud.asked(acceptconn.clone()).about(name).reply(&failed(107));
    for _ in 0..3 {
        lsockemud.asked(acceptconn.clone()).about(name).reply(&done_with(&[1, 0, 0, 0]));
    }
    let datagram = Socket::new(Family::Ax25, Kind::Dgram);
    lsockemud.asked(socket(3, 2, 0)).alone().attaching(&done(), &datagram.program);
    let expected = "socket(AF_AX25, SOCK_SEQPACKET, 0): descriptor EDOM\n\
                    accept4(SOCK_NONBLOCK | 1): -1 EINVAL\n\
                    accept: -1 EINVAL\n\
                    accept: -1 ENOTCONN\n\
                    accept: descriptor EDOM\n\
                    \x20 close-on-exec: 0\n\
                    \x20 non-blocking: 0\n\
                    \x20 | N0CALL\n\
                    \x20 length: 16\n\
                    \x20 buffer: 03 00 96 b4 64 b0 40 40 ee ee ee ee\n\
                    accept4(SOCK_NONBLOCK | SOCK_CLOEXEC): descriptor EDOM\n\
                    \x20 close-on-exec: 1\n\
                    \x20 non-blocking: 1\n\
                    \x20 | G4KLX\n\
                    accept: -1 EPROTO\n\
                    socket(AF_AX25, SOCK_DGRAM, 0): descriptor EDOM\n\
                    accept: -1 EOPNOTSUPP\n";
    assert_eq!(program.output(), expected);
    lsockemud.heard_nothing();
}

#[test]
fn accept_asks_whether_the_socket_listens_then_takes_the_socket_and_caller_lsockemud_offered() {
    accept_program(Linking::Linked);
}

#[test]
fn accept_preloaded_asks_whether_the_socket_listens_then_takes_the_socket_offered() {
    accept_program(Linking::Preloaded);
}

#[test]
fn accept_linked_statically_asks_whether_the_socket_listens_then_takes_the_socket_offered() {
    accept_program(Linking::Static);
}

#[test]
fn the_calls_on_an_inet_or_unix_socket_or_on_no_socket_reach_the_kernel() {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("kernel.c", Linking::Linked).start(lsockemud.path(), &[]);
    let expected = "socket(AF_INET, SOCK_DGRAM, 0): descriptor EDOM\n\
                    bind: 0 EDOM\n\
                    getsockname: 0 EDOM\n\
                    \x20 16 127.0.0.1\n\
                    connect: 0 EDOM\n\
                    getpeername: 0 EDOM\n\
                    \x20 16 127.0.0.1 9\n\
                    listen: -1 EOPNOTSUPP\n\
                    setsockopt(SOL_SOCKET, SO_REUSEADDR): 0 EDOM\n\
                    getsockopt(SOL_SOCKET, SO_TYPE): 0 EDOM\n\
                    \x20 4 2\n\
                    shutdown: 0 EDOM\n\
                    socket(AF_UNIX, SOCK_SEQPACKET, 0): descriptor EDOM\n\
                    connect: -1 ENOENT\n\
                    getpeername: -1 ENOTCONN\n\
                    bind: 0 EDOM\n\
                    getsockname: 0 EDOM\n\
                    \x20 1\n\
                    listen: 0 EDOM\n\
                    getsockopt(SOL_SOCKET, SO_ACCEPTCONN): 0 EDOM\n\
                    \x20 4 1\n\
                    socket(AF_UNIX, SOCK_SEQPACKET, 0): descriptor EDOM\n\
                    connect: 0 EDOM\n\
                    accept4(SOCK_CLOEXEC): descriptor EDOM\n\
                    \x20 2 1\n\
                    \x20 close-on-exec: 1\n\
                    setsockopt(SOL_AX25, AX25_WINDOW): -1 EOPNOTSUPP\n\
                    shutdown: 0 EDOM\n\
                    socket(AF_INET, SOCK_DGRAM, 0): descriptor EDOM\n\
                    bind: 0 EDOM\n\
                    getsockname: 0 EDOM\n\
                    sendto: 4 EDOM\n\
                    recvfrom: 4 EDOM\n\
                    \x20 16 127.0.0.1 ping\n\
                    sendmsg: 4 EDOM\n\
                    recvmsg: 4 EDOM\n\
                    \x20 16 127.0.0.1 pong\n\
                    sendmmsg: 2 EDOM\n\
                    recvmmsg: 2 EDOM\n\
                    \x20 one two\n\
                    socketpair: 0 EDOM\n\
                    sendmsg(SCM_RIGHTS): 1 EDOM\n\
                    recvmsg: 1 EDOM\n\
                    \x20 controllen: 24 rights: 1\n\
                    getsockname(1): -1 ENOTSOCK\n\
                    listen(1): -1 ENOTSOCK\n\
                    listen(-1): -1 EBADF\n\
                    accept(1): -1 ENOTSOCK\n\
                    accept4(-1): -1 EBADF\n\
                    recvfrom(1): -1 ENOTSOCK\n\
                    sendto(-1): -1 EBADF\n";
    assert_eq!(program.output(), expected);
    lsockemud.heard_nothing();
}

const ABSENT: &str = "socket(AF_AX25, SOCK_SEQPACKET, 0): -1 EAFNOSUPPORT\n\
                      socketpair: 0 EDOM\n\
                      bind(rax25/ax25/seqpacket/<pid>): 0 EDOM\n\
                      bind: -1 ENOTCONN\n\
                      getsockname: -1 ENOTCONN\n\
                      accept: -1 ENOTCONN\n\
                      setsockopt(SOL_SOCKET, SO_RCVTIMEO): 0 EDOM\n\
                      getsockopt(SOL_SOCKET, SO_TYPE): -1 ENOTCONN\n";

#[test]
fn with_no_service_socket_socket_is_eafnosupport_and_a_call_on_one_of_ours_enotconn() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("lsockemud.sock");
    let program = SOURCES.build("absent.c", Linking::Linked).start(&missing, &[]);
    assert_eq!(program.output(), ABSENT);
}

#[test]
fn a_setgid_program_ignores_rax25_socket_and_asks_at_the_compiled_in_path() {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("absent.c", Linking::Linked).setgid();
    let running = program.start(lsockemud.path(), &[]);
    lsockemud.heard_nothing_for(Duration::from_millis(500));
    assert_eq!(running.output(), ABSENT);
}

#[test]
fn a_service_socket_nothing_listens_on_is_as_if_it_were_not_there() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("lsockemud.sock");
    let left: OwnedFd = rustix::net::socket_with(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC,
        None,
    )
    .unwrap();
    rustix::net::bind(&left, &SocketAddrUnix::new(&path).unwrap()).unwrap();
    let program = SOURCES.build("absent.c", Linking::Linked).start(&path, &[]);
    assert_eq!(program.output(), ABSENT);
}

#[test]
fn a_signal_while_waiting_for_the_reply_is_eintr_unless_the_handler_restarts_the_call() {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("signal.c", Linking::Linked).start(lsockemud.path(), &[]);
    let name = format!("rax25/ax25/seqpacket/{:x}", program.id());
    let bind = call(Call::Bind { address: KZ2X_1.to_vec() });
    let interrupted = lsockemud.asked(bind.clone()).about(&name);
    let restarted = lsockemud.asked(bind).about(&name);
    drop(interrupted);
    thread::sleep(Duration::from_millis(300));
    restarted.reply(&done());
    let expected = "socketpair: 0 EDOM\n\
                    bind(rax25/ax25/seqpacket/<pid>): 0 EDOM\n\
                    bind: -1 EINTR\n\
                    bind: 0 EDOM\n";
    assert_eq!(program.output(), expected);
    lsockemud.heard_nothing();
}

fn connect_interrupted_program(linking: Linking) {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES
        .build("connect_signal.c", linking)
        .start(lsockemud.path(), &[Path::new("3"), Path::new("5")]);
    let ours = Socket::new(Family::Ax25, Kind::Seqpacket);
    lsockemud.asked(socket(3, 5, 0)).alone().attaching(&done(), &ours.program);
    let connect = call(Call::Connect { nonblocking: false, address: KZ2X_2.to_vec() });
    for signal in [libc::SIGUSR1, libc::SIGUSR2] {
        let placed = lsockemud.asked(connect.clone()).about(&ours.name);
        program.signal(signal);
        placed.interrupted().reply(&Reply::Fill);
        filled(&lsockemud, &ours).reply(&failed(libc::EINPROGRESS));
    }
    let answered = lsockemud.asked(connect.clone()).about(&ours.name);
    program.signal(libc::SIGHUP);
    program.signal(libc::SIGWINCH);
    program.signal(libc::SIGPIPE);
    answered.still_open_after(Duration::from_millis(300)).reply(&done());
    for (signal, outcome) in [(libc::SIGUSR2, done()), (libc::SIGUSR1, failed(libc::ETIMEDOUT))] {
        let placed = lsockemud.asked(connect.clone()).about(&ours.name);
        program.signal(signal);
        placed.interrupted().reply(&outcome);
    }
    let expected = "socket: descriptor EDOM\n\
         connect: -1 EINPROGRESS\n\
         \x20 handled: 1\n\
         connect: -1 EINTR\n\
         \x20 handled: 2\n\
         connect: 0 EDOM\n\
         \x20 handled: 2\n\
         connect: 0 EDOM\n\
         \x20 handled: 3\n\
         connect: -1 ETIMEDOUT\n\
         \x20 handled: 4\n";
    assert_eq!(program.output(), expected);
    lsockemud.heard_nothing();
}

#[test]
fn a_blocking_ax25_connect_a_signal_interrupts_is_einprogress_or_eintr_as_its_handler_restarts_or_not()
 {
    connect_interrupted_program(Linking::Linked);
}

#[test]
fn a_blocking_ax25_connect_preloaded_a_signal_interrupts_is_einprogress_or_eintr_as_its_handler_says()
 {
    connect_interrupted_program(Linking::Preloaded);
}

#[test]
fn a_blocking_ax25_connect_linked_statically_a_signal_interrupts_is_einprogress_or_eintr() {
    connect_interrupted_program(Linking::Static);
}

#[test]
fn the_lowest_numbered_of_two_signals_pending_decides_and_both_handlers_run() {
    let restarting_lower = ([libc::SIGUSR2, libc::SIGUSR1], "EINPROGRESS");
    let interrupting_lower = ([libc::SIGUSR1, libc::SIGQUIT], "EINTR");
    for (signals, printed) in [restarting_lower, interrupting_lower] {
        let lsockemud = Lsockemud::listen();
        let (program, ours, placed) = connecting_once(&lsockemud);
        program.stopped();
        for signal in signals {
            program.signal(signal);
        }
        program.signal(libc::SIGCONT);
        placed.interrupted().reply(&Reply::Fill);
        filled(&lsockemud, &ours).reply(&failed(libc::EINPROGRESS));
        let expected = format!("socket: descriptor EDOM\nconnect: -1 {printed}\n  handled: 2\n");
        assert_eq!(program.output(), expected, "{signals:?}");
        lsockemud.heard_nothing();
    }
}

#[test]
fn a_reply_that_waits_beside_a_signal_is_what_connect_returns_and_no_interruption_is_sent() {
    let lsockemud = Lsockemud::listen();
    let (program, _ours, placed) = connecting_once(&lsockemud);
    program.stopped();
    program.signal(libc::SIGUSR2);
    let answered = placed.replied(&done());
    program.signal(libc::SIGCONT);
    answered.closed_by_the_program();
    let expected = "socket: descriptor EDOM\n\
                    connect: 0 EDOM\n\
                    \x20 handled: 1\n";
    assert_eq!(program.output(), expected);
    lsockemud.heard_nothing();
}

const UNANSWERED: &str = "socket: descriptor EDOM\n\
                          connect: -1 ETIMEDOUT\n\
                          \x20 handled: 1\n";

fn connecting_once(lsockemud: &Lsockemud) -> (Running, Socket, Asked) {
    let program = SOURCES
        .build("connect_signal.c", Linking::Linked)
        .start(lsockemud.path(), &[Path::new("3"), Path::new("1")]);
    let ours = Socket::new(Family::Ax25, Kind::Seqpacket);
    lsockemud.asked(socket(3, 5, 0)).alone().attaching(&done(), &ours.program);
    let connect = call(Call::Connect { nonblocking: false, address: KZ2X_2.to_vec() });
    let placed = lsockemud.asked(connect).about(&ours.name);
    (program, ours, placed)
}

#[test]
fn an_interruption_lsockemud_never_answers_is_etimedout_and_the_handler_runs() {
    let lsockemud = Lsockemud::listen();
    let (program, _ours, placed) = connecting_once(&lsockemud);
    program.signal(libc::SIGUSR2);
    placed.interrupted().closed_by_the_program();
    assert_eq!(program.output(), UNANSWERED);
    lsockemud.heard_nothing();
}

#[test]
fn a_count_of_filler_lsockemud_never_answers_is_etimedout_and_the_handler_runs() {
    let lsockemud = Lsockemud::listen();
    let (program, ours, placed) = connecting_once(&lsockemud);
    program.signal(libc::SIGUSR2);
    placed.interrupted().reply(&Reply::Fill);
    filled(&lsockemud, &ours).closed_by_the_program();
    assert_eq!(program.output(), UNANSWERED);
    lsockemud.heard_nothing();
}

#[test]
fn a_handler_runs_under_the_programs_mask_after_connect_has_closed_every_descriptor_it_opened() {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("connect_handler.c", Linking::Linked).start(lsockemud.path(), &[]);
    let ours = Socket::new(Family::Ax25, Kind::Seqpacket);
    lsockemud.asked(socket(3, 5, 0)).alone().attaching(&done(), &ours.program);
    let connect = call(Call::Connect { nonblocking: false, address: KZ2X_2.to_vec() });
    let placed = lsockemud.asked(connect).about(&ours.name);
    program.signal(libc::SIGUSR2);
    placed.interrupted().reply(&Reply::Fill);
    filled(&lsockemud, &ours).reply(&failed(libc::EINPROGRESS));
    let expected = "socket: descriptor EDOM\n\
                    connect: -1 EINTR\n\
                    \x20 descriptors open in the handler: 0 more\n\
                    \x20 blocked in the handler: HUP USR2\n";
    assert_eq!(program.output(), expected);
    lsockemud.heard_nothing();
}

#[test]
fn a_blocking_connect_lsockemud_never_accepts_is_etimedout() {
    let lsockemud = Lsockemud::listen();
    let _waiting = lsockemud.accepting_no_more();
    let program = SOURCES.build("connect_once.c", Linking::Linked).start(lsockemud.path(), &[]);
    let expected = "socketpair: 0 EDOM\n\
                    bind(rax25/ax25/seqpacket/<pid>): 0 EDOM\n\
                    connect: -1 ETIMEDOUT\n";
    assert_eq!(program.output(), expected);
}

#[test]
fn a_blocking_connect_that_cannot_watch_for_signals_is_emfile_before_lsockemud_hears_of_it() {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES
        .build("connect_once.c", Linking::Linked)
        .start(lsockemud.path(), &[Path::new("one-descriptor-left")]);
    let expected = "socketpair: 0 EDOM\n\
                    bind(rax25/ax25/seqpacket/<pid>): 0 EDOM\n\
                    setrlimit: 0 EDOM\n\
                    connect: -1 EMFILE\n";
    assert_eq!(program.output(), expected);
    lsockemud.heard_nothing();
}

fn interrupted_fill_program(linking: Linking) {
    let lsockemud = Lsockemud::listen();
    let mut program = SOURCES.build("fill_interrupted.c", linking).start(lsockemud.path(), &[]);
    let ours = Socket::new(Family::Ax25, Kind::Seqpacket);
    lsockemud.asked(socket(3, 5, 0)).alone().attaching(&done(), &ours.program);
    let nonblocking = call(Call::Connect { nonblocking: true, address: KZ2X_2.to_vec() });
    let connecting = lsockemud.asked(nonblocking).about(&ours.name);
    program.signal_asleep(libc::SIGUSR2);
    let interrupted_once = "socket: descriptor EDOM\n\
                            fcntl: 0 EDOM\n\
                            \x20 signaled\n";
    program.printed(interrupted_once);
    connecting.reply(&Reply::Fill);
    let filled = filled(&lsockemud, &ours);
    program.signal_asleep(libc::SIGUSR2);
    let interrupted_twice = format!("{interrupted_once}  signaled\n");
    program.printed(&interrupted_twice);
    filled.reply(&failed(115));
    assert_eq!(program.output(), format!("{interrupted_twice}connect: -1 EINPROGRESS\n"));
    lsockemud.heard_nothing();
}

#[test]
fn a_signal_during_each_wait_of_a_nonblocking_connect_ends_neither_and_sends_nothing_twice() {
    interrupted_fill_program(Linking::Linked);
}

#[test]
fn a_signal_during_each_wait_of_a_nonblocking_connect_preloaded_ends_neither() {
    interrupted_fill_program(Linking::Preloaded);
}

#[test]
fn a_signal_during_each_wait_of_a_nonblocking_connect_linked_statically_ends_neither() {
    interrupted_fill_program(Linking::Static);
}

#[test]
fn a_signal_while_a_nonblocking_connect_waits_to_be_accepted_does_not_end_it() {
    let lsockemud = Lsockemud::listen();
    let waiting = lsockemud.accepting_no_more();
    let mut program = SOURCES
        .build("connect_once.c", Linking::Linked)
        .start(lsockemud.path(), &[Path::new("nonblocking")]);
    let name = format!("rax25/ax25/seqpacket/{:x}", program.id());
    let before = "socketpair: 0 EDOM\n\
                  bind(rax25/ax25/seqpacket/<pid>): 0 EDOM\n\
                  fcntl: 0 EDOM\n";
    program.printed(before);
    program.signal_asleep(libc::SIGUSR2);
    let interrupted = format!("{before}  signaled\n");
    program.printed(&interrupted);
    lsockemud.accepting_again(waiting);
    let nonblocking = call(Call::Connect { nonblocking: true, address: KZ2X_2.to_vec() });
    lsockemud.asked(nonblocking).about(&name).reply(&failed(libc::EISCONN));
    assert_eq!(program.output(), format!("{interrupted}connect: -1 EISCONN\n"));
    lsockemud.heard_nothing();
}
