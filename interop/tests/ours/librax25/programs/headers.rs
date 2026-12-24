// SPDX-License-Identifier: ISC

use std::path::Path;
use std::process::Command;

use rax25_testkit::program::{self, INCLUDE, Linking};

use crate::librax25::programs::SOURCES;

const HEADERS: [&str; 15] = [
    "agwpe",
    "agwpe_client",
    "agwpe_config",
    "ax25io",
    "axcommon",
    "axconfig",
    "axlib",
    "axmon",
    "daemon",
    "mheard",
    "nrconfig",
    "procutils",
    "rsconfig",
    "ttyutils",
    "wampes_client",
];

fn compiles(directory: &Path, name: &str, includes: &[&str]) {
    let mut text: String =
        includes.iter().map(|header| format!("#include <netax25/{header}.h>\n")).collect();
    text.push_str("int main(void) { return 0; }\n");
    let source = directory.join(name).with_extension("c");
    std::fs::write(&source, text).unwrap();
    let object = source.with_extension("o");
    program::compile(&source, &object, &["-pedantic", "-c", "-I", INCLUDE].map(Into::into));
}

#[test]
fn librax25_has_these_headers_and_no_others() {
    let mut files: Vec<String> = std::fs::read_dir(Path::new(INCLUDE).join("netax25"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    assert_eq!(files, HEADERS.map(|header| format!("{header}.h")));
}

#[test]
fn each_header_compiles_by_itself() {
    let directory = tempfile::tempdir().unwrap();
    for header in HEADERS {
        compiles(directory.path(), header, &[header]);
    }
}

#[test]
fn a_program_may_include_agwpe_h_beside_axlib_h() {
    let directory = tempfile::tempdir().unwrap();
    compiles(directory.path(), "both", &["agwpe", "axlib"]);
}

#[test]
fn the_headers_declare_every_function_of_the_interface_and_librax25_has_each() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("lsockemud.sock");
    let program = SOURCES.build("every_function.c", Linking::Linked);
    assert_eq!(
        program.start(&missing, &[]).output(),
        "104 functions\nnull_ax25_address: 40 40 40 40 40 40 00\n"
    );
}

#[test]
fn each_header_is_what_cbindgen_writes_from_the_source() {
    for header in HEADERS {
        let output = Command::new("cbindgen")
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../librax25"))
            .args(["--quiet", "--config"])
            .arg(format!("cbindgen/{header}.toml"))
            .arg(format!("cbindgen/{header}.rs"))
            .output()
            .expect("cbindgen runs");
        assert!(output.status.success(), "{header}: {}", String::from_utf8_lossy(&output.stderr));
        let file = Path::new(INCLUDE).join(format!("netax25/{header}.h"));
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            std::fs::read_to_string(file).unwrap(),
            "{header}.h"
        );
    }
}
