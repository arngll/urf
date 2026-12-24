// SPDX-License-Identifier: ISC

use std::os::unix::fs::PermissionsExt as _;

use super::*;

#[test]
fn a_sockets_directory_is_refused_to_a_second_stationd_until_the_first_ends() {
    let dir = tempfile::tempdir().unwrap();
    let sockets = dir.path().join("sockets");
    let first = Locked::open(&sockets).unwrap();
    assert_eq!(
        Locked::open(&sockets).unwrap_err().to_string(),
        format!("another stationd is serving the sockets directory {}", sockets.display())
    );
    drop(first);
    assert_eq!(Locked::open(&sockets).unwrap().path(), sockets);
}

#[test]
fn two_sockets_directories_are_locked_apart() {
    let dir = tempfile::tempdir().unwrap();
    let _first = Locked::open(&dir.path().join("n7lem")).unwrap();
    Locked::open(&dir.path().join("kz2x")).unwrap();
}

#[test]
fn a_sockets_directory_is_made_for_its_owner_alone() {
    let dir = tempfile::tempdir().unwrap();
    let sockets = dir.path().join("run/sockets");
    let _locked = Locked::open(&sockets).unwrap();
    let mode = std::fs::metadata(&sockets).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
}

#[test]
fn a_file_in_the_place_of_the_sockets_directory_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let sockets = dir.path().join("sockets");
    std::fs::write(&sockets, "").unwrap();
    assert_eq!(
        Locked::open(&sockets).unwrap_err().to_string(),
        format!("cannot make the sockets directory {}", sockets.display())
    );
}
