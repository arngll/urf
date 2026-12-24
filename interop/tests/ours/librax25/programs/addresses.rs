// SPDX-License-Identifier: ISC

use rax25_testkit::program::Linking;

use crate::librax25::programs::SOURCES;

const ANSWERS: &str = include_str!("../../../../src/librax25/c/convert.txt");
const DEPARTURES: &str = include_str!("../../../../src/librax25/c/convert_departures.librax25.txt");

fn output(source: &str, linking: Linking) -> String {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("lsockemud.sock");
    SOURCES.build(source, linking).start(&missing, &[]).output()
}

#[test]
fn the_address_functions_give_the_answers_that_libax25s_give() {
    assert_eq!(output("convert.c", Linking::Linked), ANSWERS);
}

#[test]
fn the_static_archive_has_the_address_functions() {
    assert_eq!(output("convert.c", Linking::Static), ANSWERS);
}

#[test]
fn an_address_that_libax25_misreads_or_crashes_on_is_refused_and_nothing_is_written() {
    assert_eq!(output("convert_departures.c", Linking::Linked), DEPARTURES);
}
