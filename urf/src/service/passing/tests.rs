// SPDX-License-Identifier: ISC

use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use super::{Passed, pair};
use crate::handover::Record;

const WITHIN: Duration = Duration::from_secs(5);

async fn next(passed: &mut Passed) -> Option<Record> {
    tokio::time::timeout(WITHIN, passed.next()).await.expect("a record in time")
}

#[tokio::test]
async fn the_number_and_the_descriptor_arrive_together_in_the_order_they_were_passed() {
    let (passer, taken) = pair().unwrap();
    let mut passed = Passed::over(taken).unwrap();
    for (number, says) in [(1, b"one"), (2, b"two")] {
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        passer.pass(number, theirs.as_fd()).unwrap();
        ours.write_all(says).unwrap();
    }
    for (number, says) in [(1, b"one"), (2, b"two")] {
        let record = next(&mut passed).await.unwrap();
        let mut heard = Vec::new();
        UnixStream::from(record.connection).read_to_end(&mut heard).unwrap();
        assert_eq!((record.number, heard.as_slice()), (number, says.as_slice()));
    }
}

#[tokio::test]
async fn a_record_with_no_descriptor_is_refused_and_the_next_is_still_taken() {
    let (passer, taken) = pair().unwrap();
    let mut passed = Passed::over(taken).unwrap();
    passer.0.writable().await.unwrap();
    assert_eq!(passer.0.try_write(&9u64.to_be_bytes()).unwrap(), 8);
    let (_ours, theirs) = UnixStream::pair().unwrap();
    passer.pass(3, theirs.as_fd()).unwrap();
    assert_eq!(next(&mut passed).await.unwrap().number, 3);
}

#[tokio::test]
async fn nothing_more_arrives_once_the_other_end_has_closed() {
    let (passer, taken) = pair().unwrap();
    let mut passed = Passed::over(taken).unwrap();
    drop(passer);
    assert!(next(&mut passed).await.is_none());
}

#[tokio::test]
async fn passing_to_a_service_that_has_ended_fails() {
    let (passer, taken) = pair().unwrap();
    drop(taken);
    let (_ours, theirs) = UnixStream::pair().unwrap();
    let error = passer.pass(1, theirs.as_fd()).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
}
