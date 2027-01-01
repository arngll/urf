// SPDX-License-Identifier: ISC

use std::os::fd::AsRawFd;
use std::os::unix::net::UnixListener;
use std::process::Command;

use jiff::Timestamp;
use tonic::transport::Server;
use tonic::transport::server::Router;

use super::station::{Station, Stats};
use super::testing::serving::Listening;
use super::{Error, testing};
use crate::dial::Address;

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

#[test]
fn only_an_open_socket_passes_for_an_inherited_one() {
    let checked = |number| super::descriptors::check(number).map_err(|why| why.raw_os_error());
    let (socket, _far_end) = std::os::unix::net::UnixStream::pair().unwrap();
    assert_eq!(checked(socket.as_raw_fd()), Ok(()));
    let file = std::fs::File::open("/dev/null").unwrap();
    assert_eq!(checked(file.as_raw_fd()), Err(Some(libc::ENOTSOCK)));
    assert_eq!(checked(-1), Err(Some(libc::EBADF)));
}

fn stationd_on(dir: &tempfile::TempDir, router: Router) -> (Address, Listening) {
    let path = dir.path().join("stationd.sock");
    let listener = UnixListener::bind(&path).unwrap();
    (Address::Unix(path), Listening::on("stationd", listener, || router))
}

#[tokio::test]
async fn the_stations_stats_are_asked_for_at_stationds_address() {
    let dir = tempfile::tempdir().unwrap();
    let stats = Stats { started: Timestamp::constant(1_760_000_000, 0) };
    let router = Server::builder().add_service(testing::station::serving(stats));
    let (stationd, _serving) = stationd_on(&dir, router);
    assert_eq!(Station::at(&stationd).stats().await.unwrap(), stats);
}

#[tokio::test]
async fn a_stationd_that_refuses_the_stations_stats_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let (stationd, _serving) = stationd_on(&dir, testing::heard::serving(Vec::new()));
    match Station::at(&stationd).stats().await {
        Err(Error::Call(crate::calls::Error::Refused(status))) => {
            assert_eq!(status.code(), tonic::Code::Unimplemented);
        }
        other => panic!("{other:?}"),
    }
}
