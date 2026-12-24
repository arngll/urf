// SPDX-License-Identifier: ISC

use std::path::Path;

use rax25_testkit::program::{Linking, Program};

use crate::librax25::programs::SOURCES;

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
    assert_eq!(
        answers("axports.c", "axports"),
        include_str!("../../../../src/librax25/c/axports.txt")
    );
}

#[test]
fn an_axports_line_that_libax25_misreads_is_refused_and_a_null_pointer_finds_no_port() {
    let expected = include_str!("../../../../src/librax25/c/axports_departures.librax25.txt");
    assert_eq!(answers("axports_departures.c", "axports"), expected);
}

#[test]
fn the_netrom_port_functions_read_nrports_as_its_manual_page_describes() {
    assert_eq!(
        answers("nrports.c", "nrports"),
        include_str!("../../../../src/librax25/c/nrports.txt")
    );
}

#[test]
fn a_netrom_port_has_a_callsign_an_alias_of_six_characters_and_a_length_and_null_finds_none() {
    let expected = include_str!("../../../../src/librax25/c/nrports_departures.librax25.txt");
    assert_eq!(answers("nrports_departures.c", "nrports"), expected);
}

#[test]
fn the_rose_port_functions_read_rsports_as_its_manual_page_describes() {
    assert_eq!(
        answers("rsports.c", "rsports"),
        include_str!("../../../../src/librax25/c/rsports.txt")
    );
}

#[test]
fn a_rose_port_has_an_address_of_ten_digits_and_null_finds_none() {
    let expected = include_str!("../../../../src/librax25/c/rsports_departures.librax25.txt");
    assert_eq!(answers("rsports_departures.c", "rsports"), expected);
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
