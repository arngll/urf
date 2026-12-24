// SPDX-License-Identifier: ISC

use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsFd;
use std::time::Duration;

use tokio::io::AsyncWriteExt;

use super::*;

fn pair() -> (UnixStream, UnixStream) {
    UnixStream::pair().unwrap()
}

async fn soon<T>(what: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), what).await.expect("in time")
}

#[tokio::test]
async fn a_record_arrives_with_its_number_and_a_descriptor_for_the_same_file() {
    let (ours, theirs) = pair();
    let (mut kept, passed) = std::os::unix::net::UnixStream::pair().unwrap();
    send(&ours, 0x0102_0304_0506_0708, passed.as_fd()).unwrap();
    drop(passed);
    let record = soon(receive(&theirs)).await.unwrap().unwrap();
    assert_eq!(record.number, 0x0102_0304_0506_0708);
    kept.write_all(b"hello").unwrap();
    let mut heard = [0; 5];
    std::os::unix::net::UnixStream::from(record.connection).read_exact(&mut heard).unwrap();
    assert_eq!(&heard, b"hello");
}

#[tokio::test]
async fn a_descriptor_received_is_not_inherited_by_a_program_that_is_run() {
    let (ours, theirs) = pair();
    send(&ours, 1, theirs.as_fd()).unwrap();
    let record = soon(receive(&theirs)).await.unwrap().unwrap();
    let flags = rustix::io::fcntl_getfd(&record.connection).unwrap();
    assert_eq!(flags, rustix::io::FdFlags::CLOEXEC);
}

#[tokio::test]
async fn records_sent_together_are_received_one_at_a_time() {
    let (ours, theirs) = pair();
    send(&ours, 1, theirs.as_fd()).unwrap();
    send(&ours, 2, theirs.as_fd()).unwrap();
    assert_eq!(soon(receive(&theirs)).await.unwrap().unwrap().number, 1);
    assert_eq!(soon(receive(&theirs)).await.unwrap().unwrap().number, 2);
}

#[tokio::test]
async fn a_socket_that_closes_between_records_has_no_more_of_them() {
    let (ours, theirs) = pair();
    drop(ours);
    assert!(soon(receive(&theirs)).await.unwrap().is_none());
}

#[tokio::test]
async fn a_record_with_no_descriptor_or_cut_short_is_an_error() {
    let (mut ours, theirs) = pair();
    ours.write_all(&[0; 8]).await.unwrap();
    assert_eq!(soon(receive(&theirs)).await.err().unwrap().kind(), ErrorKind::InvalidData);
    ours.write_all(&[0; 3]).await.unwrap();
    drop(ours);
    assert_eq!(soon(receive(&theirs)).await.err().unwrap().kind(), ErrorKind::UnexpectedEof);
}

#[tokio::test]
async fn a_socket_that_is_full_takes_no_record() {
    let (ours, theirs) = pair();
    let full = loop {
        if let Err(why) = send(&ours, 1, theirs.as_fd()) {
            break why;
        }
    };
    assert!(is_full(&full), "{full}");
}

#[tokio::test]
async fn what_is_tied_to_a_connection_is_taken_once_or_dropped_with_it() {
    let (told, closed) = tokio::sync::oneshot::channel::<()>();
    let (_ours, theirs) = pair();
    let socket = Tied::new(theirs, told);
    let tie = socket.connect_info();
    let told = tie.take().expect("nothing has taken it");
    assert!(tie.take().is_none());
    drop((socket, told));
    assert!(closed.await.is_err());

    let (told, closed) = tokio::sync::oneshot::channel::<()>();
    let (_ours, theirs) = pair();
    let socket = Tied::new(theirs, told);
    let _tie = socket.connect_info();
    drop(socket);
    assert!(soon(closed).await.is_err(), "it is dropped though a request still holds the tie");
}
