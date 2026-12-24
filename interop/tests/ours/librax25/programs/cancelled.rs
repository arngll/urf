// SPDX-License-Identifier: ISC

use std::path::Path;

use rax25_testkit::program::{FORTIFIED, Linking};

use crate::librax25::programs::SOURCES;

const CANCELLED: &str = "pthread_join: 0 EDOM\n\
                         \x20 cancelled: 1\n\
                         \x20 cleanup handlers run: 1\n";

fn cancelled_in(call: &str, linking: Linking, flags: &[&str]) -> String {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("lsockemud.sock");
    let fifo = directory.path().join("fifo");
    let listener = directory.path().join("listener");
    let program = SOURCES.build_with("cancelled.c", linking, flags);
    program.start(&missing, &[Path::new(call), &fifo, &listener]).output()
}

fn assert_cancelled(call: &str) {
    assert_eq!(cancelled_in(call, Linking::NotLinked, &[]), CANCELLED, "without librax25");
    assert_eq!(cancelled_in(call, Linking::Preloaded, &[]), CANCELLED, "with librax25 preloaded");
    assert_eq!(cancelled_in(call, Linking::Static, &[]), CANCELLED, "linked statically");
}

fn assert_cancelled_fortified(call: &str) {
    assert_eq!(cancelled_in(call, Linking::Preloaded, &FORTIFIED), CANCELLED);
}

#[test]
fn a_thread_blocked_in_open_is_cancelled_and_the_program_goes_on() {
    assert_cancelled("open");
}

#[test]
fn a_thread_blocked_in_open64_is_cancelled_and_the_program_goes_on() {
    assert_cancelled("open64");
}

#[test]
fn a_thread_blocked_in_fopen_is_cancelled_and_the_program_goes_on() {
    assert_cancelled("fopen");
}

#[test]
fn a_thread_blocked_in_fopen64_is_cancelled_and_the_program_goes_on() {
    assert_cancelled("fopen64");
}

#[test]
fn a_thread_blocked_in_read_is_cancelled_and_the_program_goes_on() {
    assert_cancelled("read");
}

#[test]
fn a_thread_blocked_in_connect_is_cancelled_and_the_program_goes_on() {
    assert_cancelled("connect");
}

#[test]
fn a_thread_blocked_in_a_fortified_open_is_cancelled_and_the_program_goes_on() {
    assert_cancelled_fortified("open");
}

#[test]
fn a_thread_blocked_in_a_fortified_open64_is_cancelled_and_the_program_goes_on() {
    assert_cancelled_fortified("open64");
}

#[test]
fn a_thread_blocked_in_a_fortified_read_is_cancelled_and_the_program_goes_on() {
    assert_cancelled_fortified("read");
}
