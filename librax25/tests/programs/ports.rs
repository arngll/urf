// SPDX-License-Identifier: ISC

use std::path::Path;

use rax25_testkit::program::{Linking, Program};

use crate::SOURCES;

fn answers(source: &str, file: &str) -> String {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("lsockemud.sock");
    let file = directory.path().join(file);
    SOURCES.build(source, Linking::Linked).start_with_ports(&missing, &file).output()
}

fn ports_file(program: &Program) -> String {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("lsockemud.sock");
    program.start_with_ports(&missing, Path::new("/station/axports")).output()
}

#[test]
fn the_ax25_port_functions_give_the_answers_that_libax25s_give() {
    assert_eq!(answers("axports.c", "axports"), include_str!("../c/axports.txt"));
}

#[test]
fn an_axports_line_that_libax25_misreads_is_refused_and_a_null_pointer_finds_no_port() {
    let expected = include_str!("../c/axports_departures.librax25.txt");
    assert_eq!(answers("axports_departures.c", "axports"), expected);
}

#[test]
fn rax25_config_directory_names_the_directory_of_the_port_files() {
    let program = SOURCES.build("ports_file.c", Linking::Linked);
    assert_eq!(ports_file(&program), "/station/axports\n");
}

#[test]
fn a_setgid_program_ignores_rax25_config_directory() {
    let program = SOURCES.build("ports_file.c", Linking::Linked).setgid();
    assert_eq!(ports_file(&program), "/etc/ax25/axports\n");
}
