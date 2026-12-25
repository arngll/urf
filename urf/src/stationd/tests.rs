// SPDX-License-Identifier: ISC

use std::process::Command;

#[test]
fn a_program_that_does_not_exist_is_an_error_when_descriptor_3_was_free() {
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let socket = rustix::io::fcntl_dupfd_cloexec(&theirs, 16).unwrap();
    drop((ours, theirs));
    let mut command = Command::new("/no/such/program");
    super::pass(socket, &mut command).unwrap();
    let error = command.spawn().unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
}
