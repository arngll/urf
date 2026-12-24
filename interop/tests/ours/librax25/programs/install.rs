// SPDX-License-Identifier: ISC

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use rax25_testkit::program::{self, INCLUDE};

use crate::librax25::programs::SOURCES;

const ANSWERS: &str = include_str!("../../../../src/librax25/c/convert.txt");

const INSTALLED: [&str; 23] = [
    "include",
    "include/rax25",
    "include/rax25/netax25",
    "include/rax25/netax25/agwpe.h",
    "include/rax25/netax25/agwpe_client.h",
    "include/rax25/netax25/agwpe_config.h",
    "include/rax25/netax25/ax25io.h",
    "include/rax25/netax25/axcommon.h",
    "include/rax25/netax25/axconfig.h",
    "include/rax25/netax25/axlib.h",
    "include/rax25/netax25/axmon.h",
    "include/rax25/netax25/daemon.h",
    "include/rax25/netax25/mheard.h",
    "include/rax25/netax25/nrconfig.h",
    "include/rax25/netax25/procutils.h",
    "include/rax25/netax25/rsconfig.h",
    "include/rax25/netax25/ttyutils.h",
    "include/rax25/netax25/wampes_client.h",
    "lib",
    "lib/librax25.so",
    "lib/rax25",
    "lib/rax25/libax25.so -> ../librax25.so",
    "lib/rax25/libax25io.so -> ../librax25.so",
];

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

fn install(prefix: &Path) {
    let output = Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../librax25/install.sh"))
        .arg(library())
        .arg(prefix)
        .output()
        .expect("install.sh runs");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

fn tree(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut directories = vec![root.to_owned()];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let name = path.strip_prefix(root).unwrap().display().to_string();
            let kind = entry.file_type().unwrap();
            if kind.is_symlink() {
                let target = std::fs::read_link(&path).unwrap();
                found.push(format!("{name} -> {}", target.display()));
            } else {
                found.push(name);
            }
            if kind.is_dir() {
                directories.push(path);
            }
        }
    }
    found.sort();
    found
}

#[test]
fn install_sh_lays_out_the_library_its_aliases_and_the_headers_under_a_prefix() {
    let directory = tempfile::tempdir().unwrap();
    let prefix = directory.path().join("prefix");
    install(&prefix);
    assert_eq!(tree(&prefix), INSTALLED);

    let installed = std::fs::read(prefix.join("lib/librax25.so")).unwrap();
    assert!(installed == std::fs::read(library()).unwrap(), "lib/librax25.so is not the library");
}

#[test]
fn install_sh_replaces_what_an_earlier_run_installed() {
    let prefix = tempfile::tempdir().unwrap();
    install(prefix.path());
    std::fs::write(prefix.path().join("lib/librax25.so"), "an older library").unwrap();
    install(prefix.path());
    assert_eq!(tree(prefix.path()), INSTALLED);

    let installed = std::fs::read(prefix.path().join("lib/librax25.so")).unwrap();
    assert!(installed == std::fs::read(library()).unwrap(), "lib/librax25.so is not the library");
}

#[test]
fn install_sh_given_no_prefix_says_how_it_is_used() {
    let output = Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../librax25/install.sh"))
        .arg(library())
        .output()
        .expect("install.sh runs");
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "usage: install.sh LIBRARY PREFIX\n");
}

#[test]
fn a_program_built_from_what_install_sh_installed_runs_with_librax25_alone() {
    let prefix = tempfile::tempdir().unwrap();
    install(prefix.path());
    let source = Path::new(SOURCES.directory).join("convert.c");
    let executable = prefix.path().join("convert");
    let include = prefix.path().join("include/rax25");
    let mut run_path = OsString::from("-Wl,-rpath,");
    run_path.push(prefix.path().join("lib"));
    let arguments = [
        "-I".into(),
        include.into(),
        "-L".into(),
        prefix.path().join("lib/rax25").into(),
        run_path,
        "-lax25".into(),
        "-lax25io".into(),
    ];
    program::compile(&source, &executable, &arguments);
    assert_eq!(ax25_libraries_needed(&executable), ["librax25.so"]);

    let output = Command::new(executable).output().expect("the program starts");
    assert!(output.status.success(), "{}", output.status);
    assert_eq!(String::from_utf8(output.stdout).unwrap(), ANSWERS);
}
