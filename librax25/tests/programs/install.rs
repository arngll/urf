// SPDX-License-Identifier: ISC

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use rax25_testkit::program::{self, INCLUDE};

use crate::SOURCES;

fn library() -> PathBuf {
    program::library(Path::new(SOURCES.target_tmpdir)).join("librax25.so")
}

fn dynamic_entries(file: &Path, tag: &str) -> Vec<String> {
    let output = Command::new("readelf")
        .args(["--dynamic", "--wide"])
        .arg(file)
        .env("LC_ALL", "C")
        .output()
        .expect("readelf runs");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter(|line| line.contains(tag))
        .map(|line| {
            let (_, name) = line.split_once('[').unwrap();
            name.trim_end().trim_end_matches(']').to_owned()
        })
        .collect()
}

fn ax25_libraries_needed(program: &Path) -> Vec<String> {
    let mut needed = dynamic_entries(program, "(NEEDED)");
    needed.retain(|name| name.contains("ax25"));
    needed
}

#[test]
fn the_shared_library_is_named_librax25_so() {
    assert_eq!(dynamic_entries(&library(), "(SONAME)"), ["librax25.so"]);
}

#[test]
fn a_program_linked_through_an_alias_needs_librax25_so() {
    let directory = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(library(), directory.path().join("libax25.so")).unwrap();
    let source = Path::new(SOURCES.directory).join("convert.c");
    let executable = directory.path().join("convert");
    let mut arguments: Vec<OsString> = vec!["-I".into(), INCLUDE.into()];
    arguments.extend(program::dynamic(directory.path(), "ax25"));
    program::compile(&source, &executable, &arguments);
    assert_eq!(ax25_libraries_needed(&executable), ["librax25.so"]);
}
