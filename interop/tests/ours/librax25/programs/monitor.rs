// SPDX-License-Identifier: ISC

use rax25_testkit::program::Linking;

use crate::librax25::programs::SOURCES;

#[test]
fn a_monitors_sources_are_opened_polled_read_and_retired() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("lsockemud.sock");
    let axports = directory.path().join("axports");
    std::fs::write(&axports, "radio KZ2X-1 9600 256 2 2m\n").unwrap();
    let program = SOURCES.build("axmon.c", Linking::Linked);
    let printed = program.start_with_ports(&missing, &axports).output();
    assert_eq!(printed, include_str!("../../../../src/librax25/c/axmon.txt"));
}
