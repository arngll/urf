// SPDX-License-Identifier: ISC

use std::io::{Read, Write};
use std::os::fd::AsFd;

use rax25_wire::{Family, Kind};
use rustix::io::{Errno, FdFlags};
use rustix::net::{SocketType, sockopt};

use super::*;
use crate::testing::{name_of, patient, pipe, receive, send};

fn message(received: Received) -> Message {
    match received {
        Received::Message(message) => message,
        Received::Closed => panic!("the program closed its end"),
    }
}

fn through(attached: OwnedFd, read_end: OwnedFd) -> String {
    std::fs::File::from(attached).write_all(b"through").unwrap();
    let mut heard = [0; 7];
    std::fs::File::from(read_end).read_exact(&mut heard).unwrap();
    String::from_utf8(heard.to_vec()).unwrap()
}

fn ax25() -> Pair {
    Pair::new(Family::Ax25, Kind::Seqpacket).unwrap()
}

#[tokio::test]
async fn the_programs_end_is_a_sequenced_packet_socket_named_for_its_cookie() {
    let pair = Pair::new(Family::Rose, Kind::Seqpacket).unwrap();
    let cookie = sockopt::socket_cookie(&pair.program).unwrap();
    assert_eq!(name_of(&pair.program), format!("rax25/rose/seqpacket/{cookie:x}").into_bytes());
    assert_eq!(pair.cookie, Cookie(cookie));
    assert_eq!(sockopt::socket_type(&pair.program).unwrap(), SocketType::SEQPACKET);
    assert_eq!(rustix::io::fcntl_getfd(&pair.program).unwrap(), FdFlags::CLOEXEC);
}

#[tokio::test]
async fn the_cookie_of_a_copy_of_the_programs_end_is_the_pairs() {
    let pair = ax25();
    let copy = pair.program.try_clone().unwrap();
    assert_eq!(Cookie::of(&copy), Ok(pair.cookie));
}

#[tokio::test]
async fn a_descriptor_that_is_no_socket_has_no_cookie() {
    let (read_end, _write_end) = pipe();
    assert_eq!(Cookie::of(&read_end), Err(Errno::NOTSOCK));
}

#[tokio::test]
async fn a_message_from_the_program_arrives_with_the_descriptor_attached_to_it() {
    let pair = ax25();
    let (read_end, write_end) = pipe();
    send(&pair.program, b"hello", Some(write_end.as_fd()));
    drop(write_end);
    let Message { data, attached } = message(pair.ours.receive().await.unwrap());
    assert_eq!(data, &b"hello"[..]);
    assert_eq!(through(attached.unwrap(), read_end), "through");
}

#[tokio::test]
async fn a_message_from_the_program_without_a_descriptor_arrives_alone() {
    let pair = ax25();
    send(&pair.program, b"one\r", None);
    send(&pair.program, b"two\r", None);
    let first = message(pair.ours.receive().await.unwrap());
    let second = message(pair.ours.receive().await.unwrap());
    assert_eq!((first.data, first.attached.is_none()), (Bytes::from_static(b"one\r"), true));
    assert_eq!((second.data, second.attached.is_none()), (Bytes::from_static(b"two\r"), true));
}

#[tokio::test]
async fn a_message_to_the_program_carries_the_descriptor_attached_to_it() {
    let pair = ax25();
    let (read_end, write_end) = pipe();
    pair.ours.send(b"reply", Some(write_end.as_fd())).await.unwrap();
    pair.ours.send(b"alone", None).await.unwrap();
    drop(write_end);
    patient(&pair.program);
    let Message { data, attached } = receive(&pair.program);
    assert_eq!(data, &b"reply"[..]);
    assert_eq!(through(attached.unwrap(), read_end), "through");
    let alone = receive(&pair.program);
    assert_eq!((alone.data, alone.attached.is_none()), (Bytes::from_static(b"alone"), true));
}

#[tokio::test]
async fn an_empty_message_is_not_the_program_closing_its_end() {
    let pair = ax25();
    send(&pair.program, b"", None);
    let empty = message(pair.ours.receive().await.unwrap());
    assert_eq!((empty.data, empty.attached.is_none()), (Bytes::new(), true));
    drop(pair.program);
    assert!(matches!(pair.ours.receive().await.unwrap(), Received::Closed));
}

#[tokio::test]
async fn an_empty_message_sent_just_before_the_program_closes_its_end_is_a_message_then_closed() {
    let pair = ax25();
    send(&pair.program, b"", None);
    drop(pair.program);
    let empty = message(pair.ours.receive().await.unwrap());
    assert_eq!((empty.data, empty.attached.is_none()), (Bytes::new(), true));
    assert!(matches!(pair.ours.receive().await.unwrap(), Received::Closed));
}

#[tokio::test]
async fn the_program_closing_its_end_is_told_after_what_it_sent_before() {
    let pair = ax25();
    send(&pair.program, b"last", None);
    drop(pair.program);
    assert_eq!(message(pair.ours.receive().await.unwrap()).data, &b"last"[..]);
    assert!(matches!(pair.ours.receive().await.unwrap(), Received::Closed));
}

#[tokio::test]
async fn the_program_closing_its_end_with_nothing_sent_is_told() {
    let pair = ax25();
    drop(pair.program);
    assert!(matches!(pair.ours.receive().await.unwrap(), Received::Closed));
}
