// SPDX-License-Identifier: ISC

use rax25_wire::{Reply, Request};

use crate::program::{Linking, Program};
use crate::script::{Lsockemud, text};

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
                     fopen(ordinary, \"\"): NULL EINVAL\n";

fn open(path: &str) -> Request {
    Request::Open { path: path.as_bytes().to_vec() }
}

fn done() -> Reply {
    Reply::Done { result: 0, data: Vec::new() }
}

fn files_program(linking: Linking) {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("ordinary"), "ordinary text\n").unwrap();
    let lsockemud = Lsockemud::new();
    let program = Program::build("files.c", linking).start(lsockemud.path(), &[directory.path()]);
    for _ in 0..6 {
        lsockemud.asked(open("/proc/net/dev")).alone().attaching(&done(), text(SERVED));
    }
    lsockemud.asked(open("/proc/net/nr_nodes")).alone().reply(&Reply::Failed { errno: 2 });
    lsockemud.asked(open("/proc/net/ax25")).alone().reply(&Reply::Failed { errno: 5 });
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
         \x20 | three\n"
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
    let lsockemud = Lsockemud::new();
    let program = Program::build("modes.c", linking).start(lsockemud.path(), &[directory.path()]);
    let output = program.output();
    lsockemud.heard_nothing();
    output
}

#[test]
fn fopen_in_a_program_without_the_library_takes_these_modes() {
    assert_eq!(modes_program(Linking::Without), MODES);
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
