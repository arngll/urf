// SPDX-License-Identifier: ISC

use rax25_testkit::program::{Linking, Running};
use rax25_testkit::script::{Lsockemud, text};
use rax25_wire::{Reply, Request};
use tempfile::NamedTempFile;

use crate::librax25::programs::SOURCES;

const PRINTED: &str = "fopen(ordinary, \"rbbbbbe\"): stream EDOM\n\
                       \x20 access: O_RDONLY\n\
                       \x20 close-on-exec: 1\n\
                       fopen(ordinary, \"rbbbbbbe\"): stream EDOM\n\
                       \x20 access: O_RDONLY\n\
                       \x20 close-on-exec: 0\n\
                       fopen(ordinary, \"rbbbbb+\"): stream EDOM\n\
                       \x20 access: O_RDWR\n\
                       \x20 close-on-exec: 0\n\
                       fopen(ordinary, \"rbbbbbb+\"): stream EDOM\n\
                       \x20 access: O_RDONLY\n\
                       \x20 close-on-exec: 0\n\
                       fopen(ordinary, \"rb+e\"): stream EDOM\n\
                       \x20 access: O_RDWR\n\
                       \x20 close-on-exec: 1\n\
                       fopen(ordinary, \"r,+e\"): stream EDOM\n\
                       \x20 access: O_RDONLY\n\
                       \x20 close-on-exec: 0\n\
                       fopen(/proc/net/dev, \"rbbbbbe\"): stream EDOM\n\
                       \x20 close-on-exec: 1\n\
                       fopen(/proc/net/dev, \"rbbbbbbe\"): stream EDOM\n\
                       \x20 close-on-exec: 0\n\
                       fopen(/proc/net/dev, \"rbbbbbb+\"): stream EDOM\n\
                       \x20 close-on-exec: 0\n\
                       fopen(/proc/net/dev, \"r,+e\"): stream EDOM\n\
                       \x20 close-on-exec: 0\n";

fn start(linking: Linking, lsockemud: &Lsockemud, ordinary: &NamedTempFile) -> Running {
    SOURCES.build("long_modes.c", linking).start(lsockemud.path(), &[ordinary.path()])
}

fn served_program(linking: Linking) {
    let ordinary = NamedTempFile::new().unwrap();
    let lsockemud = Lsockemud::listen();
    let program = start(linking, &lsockemud, &ordinary);
    for _ in 0..4 {
        let open = Request::Open { path: b"/proc/net/dev".to_vec() };
        let done = Reply::Done { result: 0, data: Vec::new() };
        lsockemud.asked(open).alone().attaching(&done, text("Inter-|\n"));
    }
    assert_eq!(program.output(), PRINTED);
    lsockemud.heard_nothing();
}

#[test]
fn fopen_in_a_program_without_the_library_reads_six_letters_after_the_first_up_to_a_comma() {
    let ordinary = NamedTempFile::new().unwrap();
    let lsockemud = Lsockemud::listen();
    let program = start(Linking::NotLinked, &lsockemud, &ordinary);
    assert_eq!(program.output(), PRINTED);
    lsockemud.heard_nothing();
}

#[test]
fn fopen_of_a_served_file_reads_as_much_of_the_mode_as_the_c_library_does() {
    served_program(Linking::Linked);
}

#[test]
fn fopen_of_a_served_file_preloaded_reads_as_much_of_the_mode_as_the_c_library_does() {
    served_program(Linking::Preloaded);
}

#[test]
fn fopen_of_a_served_file_linked_statically_reads_as_much_of_the_mode_as_the_c_library_does() {
    served_program(Linking::Static);
}
