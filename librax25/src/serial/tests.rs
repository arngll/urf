// SPDX-License-Identifier: ISC

use std::fs;

use rustix::io::Errno;
use tempfile::TempDir;

use super::Lock;

const DEAD: &str = "2147483646";

fn directory() -> TempDir {
    tempfile::tempdir().unwrap()
}

fn lock(directory: &TempDir) -> Lock {
    Lock::of(b"/dev/ttyS0", directory.path().to_str().unwrap().as_bytes()).unwrap()
}

#[test]
fn a_lock_is_a_file_named_for_the_line_with_the_process_id_in_ten_characters() {
    let directory = directory();
    lock(&directory).take().unwrap();
    let written = fs::read_to_string(directory.path().join("LCK..ttyS0")).unwrap();
    assert_eq!(written.len(), 11);
    assert_eq!(written.trim_start(), format!("{}\n", std::process::id()));
}

#[test]
fn a_line_is_locked_while_another_process_that_runs_has_its_lock() {
    let directory = directory();
    let file = directory.path().join("LCK..ttyS0");
    assert!(!lock(&directory).is_held());

    fs::write(&file, "         1\n").unwrap();
    assert!(lock(&directory).is_held());
    assert_eq!(lock(&directory).take(), Err(Errno::EXIST));
    assert_eq!(fs::read_to_string(&file).unwrap(), "         1\n");
}

#[test]
fn a_lock_whose_process_has_ended_is_replaced() {
    let directory = directory();
    let file = directory.path().join("LCK..ttyS0");
    fs::write(&file, format!("{DEAD}\n")).unwrap();
    assert!(!lock(&directory).is_held());
    lock(&directory).take().unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap().trim(), std::process::id().to_string());
}

#[test]
fn a_lock_that_names_no_process_is_held() {
    for content in ["", "a line", "0\n", "-1\n"] {
        let directory = directory();
        fs::write(directory.path().join("LCK..ttyS0"), content).unwrap();
        assert!(lock(&directory).is_held(), "{content:?}");
    }
}

#[test]
fn a_process_does_not_find_its_own_lock_and_may_take_it_again() {
    let directory = directory();
    lock(&directory).take().unwrap();
    assert!(!lock(&directory).is_held());
    lock(&directory).take().unwrap();
}

#[test]
fn a_lock_is_removed_once() {
    let directory = directory();
    lock(&directory).take().unwrap();
    lock(&directory).remove().unwrap();
    assert!(!directory.path().join("LCK..ttyS0").exists());
    assert_eq!(lock(&directory).remove(), Err(Errno::NOENT));
}

#[test]
fn a_line_without_a_name_has_no_lock() {
    for line in [&b""[..], b"/dev/", b"tty\0S0"] {
        assert_eq!(Lock::of(line, b"/var/lock").err(), Some(Errno::INVAL));
    }
}
