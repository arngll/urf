// SPDX-License-Identifier: ISC

use std::process::Command;

use rax25_testkit::program::{FORTIFIED, Linking};
use rax25_testkit::script::{Lsockemud, text};
use rax25_wire::{Reply, Request};

use crate::librax25::programs::SOURCES;

const SERVED: &str = "Inter-|   Receive\n face |bytes\n   ax0:       0\n";

const MODES: &str = "fopen(ordinary, \"rt\"): stream EDOM\n\
                     \x20 access: O_RDONLY\n\
                     \x20 close-on-exec: 0\n\
                     \x20 | ordinary text\n\
                     fopen(ordinary, \"rm\"): stream EDOM\n\
                     \x20 access: O_RDONLY\n\
                     \x20 close-on-exec: 0\n\
                     \x20 | ordinary text\n\
                     fopen(ordinary, \"r+b\"): stream EDOM\n\
                     \x20 access: O_RDWR\n\
                     \x20 close-on-exec: 0\n\
                     \x20 | ordinary text\n\
                     fopen(fresh, \"wxe\"): stream EDOM\n\
                     \x20 access: O_WRONLY\n\
                     \x20 close-on-exec: 1\n\
                     fopen(ordinary, \"wxe\"): NULL EEXIST\n\
                     fopen(ordinary, \"z\"): NULL EINVAL\n\
                     fopen(ordinary, \"+r\"): NULL EINVAL\n\
                     fopen(ordinary, \"\"): NULL EINVAL\n\
                     fopen(utf8, \"r,ccs=UTF-8\"): stream\n\
                     \x20 wide: 1\n\
                     \x20 first: U+00E9\n";

fn open(path: &str) -> Request {
    Request::Open { path: path.as_bytes().to_vec() }
}

fn done() -> Reply {
    Reply::Done { result: 0, data: Vec::new() }
}

fn files_program(linking: Linking) {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("ordinary"), "ordinary text\n").unwrap();
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("files.c", linking).start(lsockemud.path(), &[directory.path()]);
    for _ in 0..6 {
        lsockemud.asked(open("/proc/net/dev")).alone().attaching(&done(), text(SERVED));
    }
    lsockemud.asked(open("/proc/net/nr_nodes")).alone().reply(&Reply::Failed { errno: 2 });
    lsockemud.asked(open("/proc/net/ax25")).alone().reply(&Reply::Failed { errno: 5 });
    for _ in 0..2 {
        let link_fails_count = open("/proc/sys/net/netrom/link_fails_count");
        lsockemud.asked(link_fails_count).alone().attaching(&done(), text("2\n"));
    }
    let served = "  | Inter-|   Receive\n  |  face |bytes\n  |    ax0:       0\n";
    let expected = format!(
        "fopen(/proc/net/dev, \"r\"): stream EDOM\n\
         \x20 close-on-exec: 0\n\
         {served}\
         open(/proc/net/dev, O_RDONLY): descriptor EDOM\n\
         \x20 close-on-exec: 0\n\
         {served}\
         open(/proc/net/dev, O_RDONLY | O_CLOEXEC): descriptor EDOM\n\
         \x20 close-on-exec: 1\n\
         {served}\
         open64(/proc/net/dev, O_RDONLY): descriptor EDOM\n\
         \x20 close-on-exec: 0\n\
         {served}\
         openat(AT_FDCWD, /proc/net/dev, O_RDONLY): descriptor EDOM\n\
         \x20 close-on-exec: 0\n\
         {served}\
         fopen64(/proc/net/dev, \"re\"): stream EDOM\n\
         \x20 close-on-exec: 1\n\
         {served}\
         open(/proc/net/dev, O_WRONLY): -1 EACCES\n\
         fopen(/proc/net/nr_nodes, \"r\"): NULL ENOENT\n\
         fopen(/proc/net/ax25, \"r\"): NULL EIO\n\
         fopen(ordinary, \"r\"): stream EDOM\n\
         \x20 close-on-exec: 0\n\
         \x20 | ordinary text\n\
         fopen(missing, \"r\"): NULL ENOENT\n\
         fopen(new, \"w\"): stream EDOM\n\
         \x20 close-on-exec: 0\n\
         fopen(new, \"a\"): stream EDOM\n\
         \x20 close-on-exec: 0\n\
         fopen(new, \"r\"): stream EDOM\n\
         \x20 close-on-exec: 0\n\
         \x20 | one\n\
         \x20 | two\n\
         fopen(new, \"wx\"): NULL EEXIST\n\
         fopen(fresh, \"wxe\"): stream EDOM\n\
         \x20 close-on-exec: 1\n\
         fopen(fresh, \"rb\"): stream EDOM\n\
         \x20 close-on-exec: 0\n\
         \x20 | fresh\n\
         fopen(new, \"w+\"): stream\n\
         \x20 | three\n\
         open(/proc/sys/net/netrom/link_fails_count, O_RDONLY): descriptor EDOM\n\
         \x20 close-on-exec: 0\n\
         \x20 | 2\n\
         fopen(/proc/sys/net/netrom/link_fails_count, \"r\"): stream EDOM\n\
         \x20 close-on-exec: 0\n\
         \x20 | 2\n"
    );
    assert_eq!(program.output(), expected);
    lsockemud.heard_nothing();
}

#[test]
fn a_file_under_proc_net_opened_for_reading_is_lsockemuds_and_any_other_is_the_kernels() {
    files_program(Linking::Linked);
}

#[test]
fn a_file_under_proc_net_is_lsockemuds_in_a_program_linked_statically() {
    files_program(Linking::Static);
}

fn modes_program(linking: Linking) -> String {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("ordinary"), "ordinary text\n").unwrap();
    std::fs::write(directory.path().join("utf8"), "\u{e9}t\u{e9}\n").unwrap();
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build("modes.c", linking).start(lsockemud.path(), &[directory.path()]);
    let output = program.output();
    lsockemud.heard_nothing();
    output
}

#[test]
fn fopen_in_a_program_without_the_library_takes_these_modes() {
    assert_eq!(modes_program(Linking::NotLinked), MODES);
}

#[test]
fn fopen_takes_the_modes_the_c_library_takes() {
    assert_eq!(modes_program(Linking::Linked), MODES);
}

#[test]
fn fopen_preloaded_takes_the_modes_the_c_library_takes() {
    assert_eq!(modes_program(Linking::Preloaded), MODES);
}

#[test]
fn fopen_linked_statically_takes_the_modes_the_c_library_takes() {
    assert_eq!(modes_program(Linking::Static), MODES);
}

#[test]
fn a_fortified_open_whose_flags_are_not_constant_calls_the_checking_forms_librax25_defines() {
    let program = SOURCES.build_with("fortified.c", Linking::Linked, &FORTIFIED);
    let nm = Command::new("nm")
        .args(["--undefined-only", "--just-symbols"])
        .arg(program.executable())
        .env("LC_ALL", "C")
        .output()
        .expect("nm runs");
    let symbols = String::from_utf8(nm.stdout).unwrap();
    let opens: Vec<&str> = symbols.lines().filter(|symbol| symbol.contains("open")).collect();
    assert_eq!(opens, ["__open64_2", "__open_2", "__openat64_2", "__openat_2", "openat64"]);
}

fn fortified_program(linking: Linking) {
    let lsockemud = Lsockemud::listen();
    let program = SOURCES.build_with("fortified.c", linking, &FORTIFIED);
    let running = program.start(lsockemud.path(), &[]);
    for _ in 0..5 {
        lsockemud.asked(open("/proc/net/dev")).alone().attaching(&done(), text(SERVED));
    }
    let served =
        "  close-on-exec: 0\n  | Inter-|   Receive\n  |  face |bytes\n  |    ax0:       0\n";
    let expected = format!(
        "open(/proc/net/dev, flags): descriptor EDOM\n{served}\
         open64(/proc/net/dev, flags): descriptor EDOM\n{served}\
         openat(AT_FDCWD, /proc/net/dev, flags): descriptor EDOM\n{served}\
         openat64(AT_FDCWD, /proc/net/dev, flags): descriptor EDOM\n{served}\
         openat64(AT_FDCWD, /proc/net/dev, flags, 0): descriptor EDOM\n{served}"
    );
    assert_eq!(running.output(), expected);
    lsockemud.heard_nothing();
}

#[test]
fn a_fortified_open_of_a_file_under_proc_net_is_lsockemuds() {
    fortified_program(Linking::Linked);
}

#[test]
fn a_fortified_open_preloaded_is_lsockemuds() {
    fortified_program(Linking::Preloaded);
}

#[test]
fn a_fortified_open_linked_statically_is_lsockemuds() {
    fortified_program(Linking::Static);
}
