// SPDX-License-Identifier: ISC

use rax25_testkit::program::Linking;

use crate::librax25::programs::SOURCES;

fn streams(linking: Linking) {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("lsockemud.sock");
    let program = SOURCES.build("axio.c", linking);
    assert_eq!(
        program.start(&missing, &[]).output(),
        include_str!("../../../../src/librax25/c/axio.txt")
    );
}

#[test]
fn a_stream_translates_ends_of_lines_and_telnet_and_sends_packets_of_its_length() {
    streams(Linking::Linked);
}

#[test]
fn a_stream_in_a_program_linked_statically_does_the_same() {
    streams(Linking::Static);
}
