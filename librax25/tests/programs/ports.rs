// SPDX-License-Identifier: ISC

use std::path::Path;

use urf::packet::double::{Double, serve_at};

use crate::calls::at_nr0;
use crate::lsockemud::Daemon;
use crate::program::{Linking, Program};

const INTERFACES: &str = r#"interface "ax0" { ax25 { port "vhf"; id "KZ2X-1"; }; }
interface "nr0" { netrom { id "KZ2X-2"; alias "KZNODE"; }; }
interface "rose0" { rose { address "3100123456"; }; }
interface "ax2" { ax25 { port "hf"; id "KZ2X-5"; }; }
"#;

fn answers(source: &str, file: &str) -> String {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("lsockemud.sock");
    let file = directory.path().join(file);
    Program::build(source, Linking::Linked).start_with_ports(&missing, &file).output()
}

fn answers_with_interfaces(source: &str, file: &str) -> String {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (double, recorder) = Double::recording();
    recorder.identity_as(at_nr0());
    let packetd = runtime.block_on(serve_at(double));
    let lsockemud = Daemon::start(&packetd, INTERFACES, "ax0");
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join(file);
    Program::build(source, Linking::Linked).start_with_ports(lsockemud.path(), &file).output()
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
fn an_ax25_port_is_on_the_interface_lsockemud_serves_with_its_callsign() {
    let expected = include_str!("../c/axports.interfaces.txt");
    assert_eq!(answers_with_interfaces("axports.c", "axports"), expected);
}

#[test]
fn an_axports_line_that_libax25_misreads_is_refused_and_a_null_pointer_finds_no_port() {
    let expected = include_str!("../c/axports_departures.librax25.txt");
    assert_eq!(answers("axports_departures.c", "axports"), expected);
}

#[test]
fn rax25_config_directory_names_the_directory_of_the_port_files() {
    let program = Program::build("ports_file.c", Linking::Linked);
    assert_eq!(ports_file(&program), "/station/axports\n");
}

#[test]
fn a_setgid_program_ignores_rax25_config_directory() {
    let program = Program::build("ports_file.c", Linking::Linked).setgid();
    assert_eq!(ports_file(&program), "/etc/ax25/axports\n");
}
