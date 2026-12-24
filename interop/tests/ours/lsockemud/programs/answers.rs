// SPDX-License-Identifier: ISC

use std::path::Path;

use bytes::Bytes;
use packet_api::v1;
use rax25_testkit::program::{Linking, Running};
use urf::types::port;
use urf::types::station::testing::id;
use urf::wire::ax25::{Caller, ClientPid, Path as Digipeaters, Version};
use urf::wire::link::{Link, Medium};

use crate::lsockemud::programs::SOURCES;
use crate::lsockemud::programs::calls::{Station, established, text, until};

pub const LISTENING: &str = "socket: descriptor EDOM\n\
                         bind: 0 EDOM\n\
                         listen: 0 EDOM\n";

const CALLER: &str = "  length: 72\n\
                      \x20 N0CALL via G4KLX\n";

fn caller() -> Caller {
    Caller {
        remote: id("N0CALL"),
        local: id("KZ2X-7"),
        via: Digipeaters::new(vec![id("G4KLX")]).unwrap(),
        link: Link {
            port: port::Name::parse("vhf").unwrap(),
            medium: Medium::Wire,
            bit_rate: 1200,
            largest_frame: 330,
        },
        version: Some(Version::V2_0),
        rides_link: false,
        pid: ClientPid::TEXT,
        behind: Digipeaters::DIRECT,
    }
}

fn answered_as_text() -> v1::AnswerRequest {
    let descriptor = Bytes::from_static(&[b'r', 0, 0, 0, 0, 0, 0, 0, 3]);
    let ringing = Some(v1::ax25::Ringing { descriptor });
    let answer = v1::ax25::Answer { ringing, options: text() };
    v1::AnswerRequest { protocol: Some(v1::answer_request::Protocol::Ax25(answer)) }
}

fn rung(station: &Station, program: &mut Running) {
    program.printed(LISTENING);
    station.recorder.rings(0, caller());
    until(|| station.recorder.answers().len() == 1);
}

pub fn hello_answered(station: &Station) {
    station.recorder.send_on(0, Bytes::from_static(b"hello\r"));
    until(|| station.recorder.written(0) == [Bytes::from_static(b"welcome\r")]);
}

fn answered_and_closed(station: &Station) {
    until(|| station.recorder.disconnects(0) == 1);
    assert_eq!(station.recorder.answers(), vec![answered_as_text()]);
    assert_eq!(station.recorder.rejects(), Vec::new());
}

fn answer(linking: Linking) {
    let station = Station::start(Some(established()));
    let mut program = station.run(linking, &[Path::new("answer")]);
    rung(&station, &mut program);
    hello_answered(&station);
    let expected = format!(
        "{LISTENING}\
         poll: 1 EDOM\n\
         \x20 revents: POLLIN\n\
         accept: descriptor EDOM\n\
         {CALLER}\
         \x20 close-on-exec: 0\n\
         \x20 non-blocking: 0\n\
         getpeername: 0 EDOM\n\
         {CALLER}\
         read: 6 EDOM\n\
         \x20 | hello\n\
         write: 8 EDOM\n\
         close: 0 EDOM\n\
         close: 0 EDOM\n"
    );
    assert_eq!(program.output(), expected);
    answered_and_closed(&station);
}

#[test]
fn a_server_accepts_a_call_learns_the_caller_from_accept_and_getpeername_and_answers_a_line() {
    answer(Linking::Linked);
}

#[test]
fn a_server_preloaded_accepts_a_call_learns_the_caller_and_answers_a_line() {
    answer(Linking::Preloaded);
}

#[test]
fn a_server_linked_statically_accepts_a_call_learns_the_caller_and_answers_a_line() {
    answer(Linking::Static);
}

fn answer4(linking: Linking) {
    let station = Station::start(Some(established()));
    let mut program = station.run(linking, &[Path::new("answer4")]);
    rung(&station, &mut program);
    hello_answered(&station);
    let expected = format!(
        "{LISTENING}\
         poll: 1 EDOM\n\
         \x20 revents: POLLIN\n\
         accept4(SOCK_NONBLOCK | SOCK_CLOEXEC): descriptor EDOM\n\
         {CALLER}\
         \x20 close-on-exec: 1\n\
         \x20 non-blocking: 1\n\
         getpeername: 0 EDOM\n\
         {CALLER}\
         poll: 1 EDOM\n\
         \x20 revents: POLLIN\n\
         read: 6 EDOM\n\
         \x20 | hello\n\
         write: 8 EDOM\n\
         close: 0 EDOM\n\
         close: 0 EDOM\n"
    );
    assert_eq!(program.output(), expected);
    answered_and_closed(&station);
}

#[test]
fn accept4_with_sock_nonblock_and_sock_cloexec_gives_a_socket_non_blocking_and_close_on_exec() {
    answer4(Linking::Linked);
}

#[test]
fn accept4_preloaded_gives_a_socket_non_blocking_and_close_on_exec() {
    answer4(Linking::Preloaded);
}

#[test]
fn accept4_linked_statically_gives_a_socket_non_blocking_and_close_on_exec() {
    answer4(Linking::Static);
}

fn receive_on_listener(linking: Linking) {
    let station = Station::start(Some(established()));
    let mut program = station.run(linking, &[Path::new("listener-receive")]);
    rung(&station, &mut program);
    hello_answered(&station);
    let expected = format!(
        "{LISTENING}\
         poll: 1 EDOM\n\
         \x20 revents: POLLIN\n\
         recv: -1 ENOTCONN\n\
         recvfrom: -1 ENOTCONN\n\
         recvmsg: -1 ENOTCONN\n\
         recvmmsg(MSG_WAITFORONE): -1 ENOTCONN\n\
         recv(MSG_PEEK): -1 ENOTCONN\n\
         poll: 1 EDOM\n\
         \x20 revents: POLLIN\n\
         accept: descriptor EDOM\n\
         {CALLER}\
         \x20 close-on-exec: 0\n\
         \x20 non-blocking: 0\n\
         getpeername: 0 EDOM\n\
         {CALLER}\
         read: 6 EDOM\n\
         \x20 | hello\n\
         write: 8 EDOM\n\
         close: 0 EDOM\n\
         close: 0 EDOM\n"
    );
    assert_eq!(program.output(), expected);
    answered_and_closed(&station);
}

#[test]
fn each_receive_on_a_listening_socket_is_enotconn_and_leaves_the_call_for_accept() {
    receive_on_listener(Linking::Linked);
}

#[test]
fn each_receive_preloaded_on_a_listening_socket_is_enotconn_and_leaves_the_call() {
    receive_on_listener(Linking::Preloaded);
}

#[test]
fn each_receive_linked_statically_on_a_listening_socket_is_enotconn_and_leaves_the_call() {
    receive_on_listener(Linking::Static);
}

fn no_call(linking: Linking) {
    let station = Station::start(Some(established()));
    let program = station.run(linking, &[Path::new("no-call")]);
    let expected = format!(
        "{LISTENING}\
         fcntl: 0 EDOM\n\
         accept: -1 EAGAIN\n\
         close: 0 EDOM\n"
    );
    assert_eq!(program.output(), expected);
    assert_eq!(station.recorder.binds().len(), 1);
    assert_eq!(station.recorder.answers(), Vec::new());
}

#[test]
fn accept_on_a_non_blocking_listening_socket_with_no_call_waiting_is_eagain() {
    no_call(Linking::Linked);
}

#[test]
fn accept_preloaded_on_a_non_blocking_listening_socket_with_no_call_waiting_is_eagain() {
    no_call(Linking::Preloaded);
}

#[test]
fn accept_linked_statically_on_a_non_blocking_socket_with_no_call_waiting_is_eagain() {
    no_call(Linking::Static);
}

fn flags(linking: Linking) {
    let station = Station::start(Some(established()));
    let mut program = station.run(linking, &[Path::new("flags")]);
    rung(&station, &mut program);
    let expected = format!(
        "{LISTENING}\
         poll: 1 EDOM\n\
         \x20 revents: POLLIN\n\
         accept4(SOCK_CLOEXEC | 1): -1 EINVAL\n\
         accept: descriptor EDOM\n\
         close: 0 EDOM\n\
         close: 0 EDOM\n"
    );
    assert_eq!(program.output(), expected);
    answered_and_closed(&station);
    assert_eq!(station.recorder.written(0), Vec::<Bytes>::new());
}

#[test]
fn accept4_with_another_flag_is_einval_and_leaves_the_call_for_an_accept_with_no_address() {
    flags(Linking::Linked);
}

#[test]
fn accept4_preloaded_with_another_flag_is_einval_and_leaves_the_call() {
    flags(Linking::Preloaded);
}

#[test]
fn accept4_linked_statically_with_another_flag_is_einval_and_leaves_the_call() {
    flags(Linking::Static);
}

fn not_listening(linking: Linking) {
    let station = Station::start(Some(established()));
    let program = station.run(linking, &[Path::new("not-listening")]);
    until(|| station.recorder.connects().len() == 1);
    station.recorder.send_on(0, Bytes::from_static(b"welcome\r"));
    let expected = "socket: descriptor EDOM\n\
                    accept: -1 EINVAL\n\
                    bind: 0 EDOM\n\
                    accept: -1 EINVAL\n\
                    connect: 0 EDOM\n\
                    poll: 1 EDOM\n\
                    \x20 revents: POLLIN\n\
                    accept: -1 EINVAL\n\
                    accept4(SOCK_NONBLOCK): -1 EINVAL\n\
                    write: 6 EDOM\n\
                    read: 8 EDOM\n\
                    \x20 | welcome\n\
                    close: 0 EDOM\n";
    assert_eq!(program.output(), expected);
    until(|| station.recorder.disconnects(0) == 1);
    assert_eq!(station.recorder.written(0), [Bytes::from_static(b"hello\r")]);
}

#[test]
fn accept_on_an_unbound_a_bound_or_a_connected_socket_is_einval_and_takes_no_packet() {
    not_listening(Linking::Linked);
}

#[test]
fn accept_preloaded_on_a_socket_that_does_not_listen_is_einval_and_takes_no_packet() {
    not_listening(Linking::Preloaded);
}

#[test]
fn accept_linked_statically_on_a_socket_that_does_not_listen_is_einval_and_takes_no_packet() {
    not_listening(Linking::Static);
}

fn handed_off(linking: Linking) {
    let station = Station::start(Some(established()));
    let copier = SOURCES.build("copy.c", Linking::NotLinked);
    let arguments = [Path::new("answer-handed-off"), copier.executable()];
    let mut program = station.run(linking, &arguments);
    rung(&station, &mut program);
    station.recorder.send_on(0, Bytes::from_static(b"ping\r"));
    until(|| station.recorder.written(0) == [Bytes::from_static(b"ping\r")]);
    let expected = format!(
        "{LISTENING}\
         poll: 1 EDOM\n\
         \x20 revents: POLLIN\n\
         accept: descriptor EDOM\n\
         close: 0 EDOM\n\
         waitpid: 1 EDOM\n\
         \x20 exit: 0\n\
         close: 0 EDOM\n"
    );
    assert_eq!(program.output(), expected);
    answered_and_closed(&station);
}

#[test]
fn a_program_not_linked_with_the_library_copies_a_line_on_an_accepted_socket_as_its_stdio() {
    handed_off(Linking::Linked);
}

#[test]
fn a_server_preloaded_hands_an_accepted_socket_to_a_program_not_linked_with_the_library() {
    handed_off(Linking::Preloaded);
}

#[test]
fn a_server_linked_statically_hands_an_accepted_socket_to_a_program_not_linked_with_it() {
    handed_off(Linking::Static);
}

#[test]
fn a_program_not_linked_with_the_library_reads_end_of_file_once_the_caller_disconnects() {
    let station = Station::start(Some(established()));
    let copier = SOURCES.build("copy_to_end.c", Linking::NotLinked);
    let arguments = [Path::new("answer-handed-off"), copier.executable()];
    let mut program = station.run(Linking::Linked, &arguments);
    rung(&station, &mut program);
    station.recorder.send_on(0, Bytes::from_static(b"ping\r"));
    until(|| station.recorder.written(0) == [Bytes::from_static(b"ping\r")]);
    station.recorder.close(0);
    let expected = format!(
        "{LISTENING}\
         poll: 1 EDOM\n\
         \x20 revents: POLLIN\n\
         accept: descriptor EDOM\n\
         close: 0 EDOM\n\
         waitpid: 1 EDOM\n\
         \x20 exit: 0\n\
         close: 0 EDOM\n"
    );
    assert_eq!(program.output(), expected);
    assert_eq!(station.recorder.answers(), vec![answered_as_text()]);
}

fn forked(linking: Linking) {
    let station = Station::start(Some(established()));
    let mut program = station.run(linking, &[Path::new("answer-forked")]);
    rung(&station, &mut program);
    hello_answered(&station);
    let expected = format!(
        "{LISTENING}\
         poll: 1 EDOM\n\
         \x20 revents: POLLIN\n\
         accept: descriptor EDOM\n\
         {CALLER}\
         \x20 close-on-exec: 0\n\
         \x20 non-blocking: 0\n\
         getpeername: 0 EDOM\n\
         {CALLER}\
         read: 6 EDOM\n\
         \x20 | hello\n\
         write: 8 EDOM\n\
         close: 0 EDOM\n\
         waitpid: 1 EDOM\n\
         \x20 exit: 0\n\
         close: 0 EDOM\n"
    );
    assert_eq!(program.output(), expected);
    answered_and_closed(&station);
}

#[test]
fn a_child_accepts_a_call_on_a_listening_socket_inherited_from_its_parent() {
    forked(Linking::Linked);
}

#[test]
fn a_child_preloaded_accepts_a_call_on_a_listening_socket_inherited_from_its_parent() {
    forked(Linking::Preloaded);
}

#[test]
fn a_child_linked_statically_accepts_a_call_on_a_listening_socket_inherited_from_its_parent() {
    forked(Linking::Static);
}
