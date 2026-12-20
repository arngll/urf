// SPDX-License-Identifier: ISC

use std::io::{Read, Write};
use std::os::fd::AsFd;

use rax25_wire::{Family, Kind, Name};
use rustix::io::FdFlags;
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, sockopt};

use super::*;
use crate::testing::{name_of, patient, pipe, receive, send};

const NAME: Name = Name { family: Family::Ax25, kind: Kind::Seqpacket, number: 0x1f };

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

#[tokio::test]
async fn the_programs_end_is_a_sequenced_packet_socket_named_in_the_abstract_namespace() {
    let pair = Pair::new(&NAME).unwrap();
    assert_eq!(name_of(&pair.program), b"rax25/ax25/seqpacket/1f");
    assert_eq!(sockopt::socket_type(&pair.program).unwrap(), SocketType::SEQPACKET);
    assert_eq!(rustix::io::fcntl_getfd(&pair.program).unwrap(), FdFlags::CLOEXEC);
}

#[tokio::test]
async fn a_name_another_socket_holds_is_refused() {
    let squatter = rustix::net::socket_with(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC,
        None,
    )
    .unwrap();
    let name = Name { family: Family::Rose, kind: Kind::Seqpacket, number: 0x5eed_0001 };
    let address = SocketAddrUnix::new_abstract_name(name.to_string().as_bytes()).unwrap();
    rustix::net::bind(&squatter, &address).unwrap();
    assert_eq!(Pair::new(&name).err().map(|why| why.kind()), Some(io::ErrorKind::AddrInUse));
}

#[tokio::test]
async fn a_message_from_the_program_arrives_with_the_descriptor_attached_to_it() {
    let pair = Pair::new(&Name { number: 0x5eed_0002, ..NAME }).unwrap();
    let (read_end, write_end) = pipe();
    send(&pair.program, b"hello", Some(write_end.as_fd()));
    drop(write_end);
    let Message { data, attached } = message(pair.ours.receive().await.unwrap());
    assert_eq!(data, b"hello");
    assert_eq!(through(attached.unwrap(), read_end), "through");
}

#[tokio::test]
async fn a_message_from_the_program_without_a_descriptor_arrives_alone() {
    let pair = Pair::new(&Name { number: 0x5eed_0003, ..NAME }).unwrap();
    send(&pair.program, b"one\r", None);
    send(&pair.program, b"two\r", None);
    let first = message(pair.ours.receive().await.unwrap());
    let second = message(pair.ours.receive().await.unwrap());
    assert_eq!((first.data, first.attached.is_none()), (b"one\r".to_vec(), true));
    assert_eq!((second.data, second.attached.is_none()), (b"two\r".to_vec(), true));
}

#[tokio::test]
async fn a_message_to_the_program_carries_the_descriptor_attached_to_it() {
    let pair = Pair::new(&Name { number: 0x5eed_0004, ..NAME }).unwrap();
    let (read_end, write_end) = pipe();
    pair.ours.send(b"reply", Some(write_end.as_fd())).await.unwrap();
    pair.ours.send(b"alone", None).await.unwrap();
    drop(write_end);
    patient(&pair.program);
    let Message { data, attached } = receive(&pair.program);
    assert_eq!(data, b"reply");
    assert_eq!(through(attached.unwrap(), read_end), "through");
    let alone = receive(&pair.program);
    assert_eq!((alone.data, alone.attached.is_none()), (b"alone".to_vec(), true));
}

#[tokio::test]
async fn an_empty_message_is_not_the_program_closing_its_end() {
    let pair = Pair::new(&Name { number: 0x5eed_0005, ..NAME }).unwrap();
    send(&pair.program, b"", None);
    let empty = message(pair.ours.receive().await.unwrap());
    assert_eq!((empty.data, empty.attached.is_none()), (Vec::new(), true));
    drop(pair.program);
    assert!(matches!(pair.ours.receive().await.unwrap(), Received::Closed));
}

#[tokio::test]
async fn the_program_closing_its_end_is_told_after_what_it_sent_before() {
    let pair = Pair::new(&Name { number: 0x5eed_0006, ..NAME }).unwrap();
    send(&pair.program, b"last", None);
    drop(pair.program);
    assert_eq!(message(pair.ours.receive().await.unwrap()).data, b"last");
    assert!(matches!(pair.ours.receive().await.unwrap(), Received::Closed));
}

#[tokio::test]
async fn the_program_closing_its_end_with_nothing_sent_is_told() {
    let pair = Pair::new(&Name { number: 0x5eed_0007, ..NAME }).unwrap();
    drop(pair.program);
    assert!(matches!(pair.ours.receive().await.unwrap(), Received::Closed));
}
