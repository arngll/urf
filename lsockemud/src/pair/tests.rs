// SPDX-License-Identifier: ISC

use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::time::Duration;

use rax25_testkit::socket::{
    self, PATIENCE, accept, name_of, receive, receive_up_to, send, set_receive_timeout,
};
use rax25_wire::{Family, Kind};
use rustix::io::{Errno, FdFlags};
use rustix::net::{SocketType, sockopt};

use super::*;
use crate::testing::pipe;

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
    assert_eq!(name_of(&pair.program), format!("rax25/rose/seqpacket/{cookie:x}"));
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
async fn a_pairs_inode_is_the_one_proc_shows_for_the_programs_end() {
    let pair = ax25();
    let shown = std::fs::read_link(format!("/proc/self/fd/{}", pair.program.as_raw_fd())).unwrap();
    assert_eq!(shown.to_str(), Some(format!("socket:[{}]", pair.inode.number()).as_str()));
}

#[tokio::test]
async fn a_descriptor_that_is_no_socket_has_no_cookie() {
    let (read_end, _write_end) = pipe();
    assert_eq!(Cookie::of(&read_end), Err(Errno::NOTSOCK));
}

#[tokio::test]
async fn a_message_from_the_program_arrives_with_the_descriptor_attached_to_it() {
    let mut pair = ax25();
    let (read_end, write_end) = pipe();
    send(&pair.program, b"hello", Some(write_end.as_fd()));
    drop(write_end);
    let Message { data, attached } = message(pair.ours.incoming.receive().await.unwrap());
    assert_eq!(data, &b"hello"[..]);
    let [attached] = <[OwnedFd; 1]>::try_from(attached).unwrap();
    assert_eq!(through(attached, read_end), "through");
}

#[tokio::test]
async fn a_message_from_the_program_without_a_descriptor_arrives_alone() {
    let mut pair = ax25();
    send(&pair.program, b"one\r", None);
    send(&pair.program, b"two\r", None);
    let first = message(pair.ours.incoming.receive().await.unwrap());
    let second = message(pair.ours.incoming.receive().await.unwrap());
    assert_eq!((first.data, first.attached.is_empty()), (Bytes::from_static(b"one\r"), true));
    assert_eq!((second.data, second.attached.is_empty()), (Bytes::from_static(b"two\r"), true));
}

#[tokio::test]
async fn a_message_to_the_program_carries_the_descriptor_attached_to_it() {
    let pair = ax25();
    let (read_end, write_end) = pipe();
    pair.ours.outgoing.send(b"reply", Some(write_end.as_fd())).await.unwrap();
    pair.ours.outgoing.send(b"alone", None).await.unwrap();
    drop(write_end);
    set_receive_timeout(&pair.program);
    let socket::Message { data, attached } = receive(&pair.program);
    assert_eq!(data, &b"reply"[..]);
    assert_eq!(through(attached.unwrap(), read_end), "through");
    let alone = receive(&pair.program);
    assert_eq!((alone.data, alone.attached.is_none()), (b"alone".to_vec(), true));
}

#[tokio::test]
async fn an_empty_message_is_not_the_program_closing_its_end() {
    let mut pair = ax25();
    send(&pair.program, b"", None);
    let empty = message(pair.ours.incoming.receive().await.unwrap());
    assert_eq!((empty.data, empty.attached.is_empty()), (Bytes::new(), true));
    drop(pair.program);
    assert!(matches!(pair.ours.incoming.receive().await.unwrap(), Received::Closed));
}

#[tokio::test]
async fn an_empty_message_sent_just_before_the_program_closes_its_end_is_a_message_then_closed() {
    let mut pair = ax25();
    send(&pair.program, b"", None);
    drop(pair.program);
    let empty = message(pair.ours.incoming.receive().await.unwrap());
    assert_eq!((empty.data, empty.attached.is_empty()), (Bytes::new(), true));
    assert!(matches!(pair.ours.incoming.receive().await.unwrap(), Received::Closed));
}

#[tokio::test]
async fn the_program_closing_its_end_is_told_after_what_it_sent_before() {
    let mut pair = ax25();
    send(&pair.program, b"last", None);
    drop(pair.program);
    assert_eq!(message(pair.ours.incoming.receive().await.unwrap()).data, &b"last"[..]);
    assert!(matches!(pair.ours.incoming.receive().await.unwrap(), Received::Closed));
}

#[tokio::test]
async fn the_program_closing_its_end_with_nothing_sent_is_told() {
    let mut pair = ax25();
    drop(pair.program);
    assert!(matches!(pair.ours.incoming.receive().await.unwrap(), Received::Closed));
}

#[tokio::test]
async fn a_message_from_the_program_holds_only_its_own_octets() {
    let mut pair = ax25();
    send(&pair.program, b"hello", None);
    let Message { data, .. } = message(pair.ours.incoming.receive().await.unwrap());
    assert_eq!(data.try_into_mut().unwrap().capacity(), 5);
}

#[tokio::test]
async fn the_program_closing_its_end_is_seen_without_receiving_what_it_sent() {
    let mut pair = ax25();
    send(&pair.program, b"one", None);
    send(&pair.program, b"two", None);
    let waited = tokio::time::timeout(Duration::from_millis(100), pair.ours.incoming.closed());
    assert!(waited.await.is_err(), "messages waiting to be read were taken for a close");
    drop(pair.program);
    tokio::time::timeout(PATIENCE, pair.ours.incoming.closed()).await.unwrap().unwrap();
    assert_eq!(message(pair.ours.incoming.receive().await.unwrap()).data, &b"one"[..]);
    assert_eq!(message(pair.ours.incoming.receive().await.unwrap()).data, &b"two"[..]);
    assert!(matches!(pair.ours.incoming.receive().await.unwrap(), Received::Closed));
}

#[tokio::test]
async fn the_program_closing_an_end_it_never_wrote_on_is_seen() {
    let pair = ax25();
    drop(pair.program);
    tokio::time::timeout(PATIENCE, pair.ours.incoming.closed()).await.unwrap().unwrap();
}

#[tokio::test]
async fn a_message_that_waited_while_the_end_watched_for_the_close_is_received() {
    let mut pair = ax25();
    send(&pair.program, b"waited", None);
    let waited = tokio::time::timeout(Duration::from_millis(100), pair.ours.incoming.closed());
    assert!(waited.await.is_err(), "a message waiting to be read was taken for a close");
    let received = tokio::time::timeout(PATIENCE, pair.ours.incoming.receive()).await.unwrap();
    assert_eq!(message(received.unwrap()).data, &b"waited"[..]);
}

#[tokio::test]
async fn what_waits_on_the_end_is_discarded_and_what_the_program_sends_after_is_received() {
    let mut pair = ax25();
    send(&pair.program, b"one", None);
    send(&pair.program, b"two", None);
    pair.ours.incoming.discard_waiting().unwrap();
    send(&pair.program, b"three", None);
    assert_eq!(message(pair.ours.incoming.receive().await.unwrap()).data, &b"three"[..]);
}

#[tokio::test]
async fn discarding_with_nothing_waiting_returns_without_waiting() {
    let mut pair = ax25();
    pair.ours.incoming.discard_waiting().unwrap();
    send(&pair.program, b"after", None);
    assert_eq!(message(pair.ours.incoming.receive().await.unwrap()).data, &b"after"[..]);
}

#[tokio::test]
async fn the_program_closing_its_end_is_seen_after_what_it_sent_is_discarded() {
    let mut pair = ax25();
    send(&pair.program, b"one", None);
    drop(pair.program);
    pair.ours.incoming.discard_waiting().unwrap();
    tokio::time::timeout(PATIENCE, pair.ours.incoming.closed()).await.unwrap().unwrap();
}

#[tokio::test]
async fn the_calls_waiting_on_the_program_are_counted_by_what_one_is_charged() {
    let charge = Charge::measure().unwrap();
    let pair = ax25();
    let attached = ax25();
    assert_eq!(pair.ours.outgoing.waiting(charge).unwrap(), 0);
    for _ in 0..3 {
        pair.ours.outgoing.queue_call(attached.program.as_fd(), b"caller").unwrap();
    }
    assert_eq!(pair.ours.outgoing.waiting(charge).unwrap(), 3);
    receive(&pair.program);
    assert_eq!(pair.ours.outgoing.waiting(charge).unwrap(), 2);
    receive(&pair.program);
    receive(&pair.program);
    assert_eq!(pair.ours.outgoing.waiting(charge).unwrap(), 0);
}

#[tokio::test]
async fn a_call_the_program_has_no_room_for_is_refused_at_once() {
    let pair = ax25();
    let attached = ax25();
    let refused = (0..100_000)
        .map(|_| pair.ours.outgoing.queue_call(attached.program.as_fd(), b"caller"))
        .find_map(Result::err)
        .unwrap();
    assert_eq!(refused.kind(), io::ErrorKind::WouldBlock);
}

#[tokio::test]
async fn a_message_to_a_program_that_has_closed_its_end_is_refused() {
    let pair = ax25();
    drop(pair.program);
    let refused = pair.ours.outgoing.try_send(&[0; 72], None).unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::BrokenPipe);
}

#[tokio::test]
async fn a_datagram_offered_arrives_with_its_address_in_the_descriptor_beside_it() {
    let pair = ax25();
    assert_eq!(pair.ours.outgoing.offer(b"datagram", b"address").unwrap(), Offered::Taken);
    let received = receive(&pair.program);
    let mut address = Vec::new();
    let attached = received.attached.expect("a descriptor beside the datagram");
    std::fs::File::from(attached).read_to_end(&mut address).unwrap();
    assert_eq!((&received.data[..], &address[..]), (&b"datagram"[..], &b"address"[..]));
}

#[tokio::test]
async fn a_datagram_offered_to_a_full_socket_is_not_taken() {
    let pair = ax25();
    let offered: Vec<Offered> =
        (0..1000).map(|_| pair.ours.outgoing.offer(&[0; 1000], b"address").unwrap()).collect();
    let taken = offered.iter().take_while(|offered| **offered == Offered::Taken).count();
    assert!(taken > 0 && taken < 1000, "{taken} taken");
    assert!(offered[taken..].iter().all(|offered| *offered == Offered::Full));
}

fn stream() -> Pair {
    Pair::new(Family::Ax25, Kind::Stream).unwrap()
}

#[tokio::test]
async fn the_programs_end_of_a_stream_is_a_stream_socket_named_for_its_cookie() {
    let pair = stream();
    let cookie = sockopt::socket_cookie(&pair.program).unwrap();
    assert_eq!(name_of(&pair.program), format!("rax25/ax25/stream/{cookie:x}"));
    assert_eq!(sockopt::socket_type(&pair.program).unwrap(), SocketType::STREAM);
}

#[tokio::test]
async fn what_the_program_writes_on_a_stream_arrives_joined_and_then_its_close() {
    let mut pair = stream();
    send(&pair.program, b"one", None);
    send(&pair.program, b"two", None);
    drop(pair.program);
    assert_eq!(message(pair.ours.incoming.receive().await.unwrap()).data, &b"onetwo"[..]);
    assert!(matches!(pair.ours.incoming.receive().await.unwrap(), Received::Closed));
}

#[tokio::test]
async fn a_receive_of_up_to_a_length_leaves_the_rest_of_a_stream() {
    let mut pair = stream();
    send(&pair.program, b"fffdata", None);
    assert_eq!(message(pair.ours.incoming.receive_up_to(3).await.unwrap()).data, &b"fff"[..]);
    assert_eq!(message(pair.ours.incoming.receive().await.unwrap()).data, &b"data"[..]);
}

#[tokio::test]
async fn a_send_longer_than_a_stream_has_room_for_says_how_much_it_took() {
    let pair = stream();
    let taken = pair.ours.outgoing.try_send(&[0; 10_000_000], None).unwrap();
    assert!(taken > 0 && taken < 10_000_000, "{taken} taken");
}

#[tokio::test]
async fn a_finished_stream_ends_every_read_refuses_a_write_and_hangs_up_when_the_program_closes() {
    let Pair { ours, program, .. } = stream();
    ours.outgoing.try_send(b"last", None).unwrap();
    ours.finish().unwrap();
    ours.send_end_of_file().await.unwrap();
    for expected in [&b"last"[..], b"", b""] {
        assert_eq!(receive(&program).data, expected);
    }
    let late = rustix::net::send(&program, b"late", SendFlags::NOSIGNAL);
    assert_eq!(late, Err(Errno::PIPE));
    let waited = tokio::time::timeout(Duration::from_millis(100), ours.hung_up());
    assert!(waited.await.is_err(), "the end of the stream was taken for the program's close");
    let closing = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(program);
    });
    tokio::time::timeout(PATIENCE, ours.hung_up()).await.unwrap().unwrap();
    closing.await.unwrap();
    tokio::time::timeout(PATIENCE, ours.hung_up()).await.unwrap().unwrap();
}

fn assert_a_receive_leaves_the_next_call_whole(longest: usize) {
    let listener = stream();
    let first = stream();
    let second = stream();
    listener.ours.outgoing.queue_call(first.program.as_fd(), b"first caller").unwrap();
    listener.ours.outgoing.queue_call(second.program.as_fd(), b"second caller").unwrap();
    let mut taken = receive_up_to(&listener.program, longest).attached.into_iter();
    assert_eq!(Cookie::of(taken.next().unwrap()), Ok(first.cookie));
    let next = accept(&listener.program);
    assert_eq!(next.data, b"second caller");
    assert_eq!(Cookie::of(next.attached.unwrap()), Ok(second.cookie));
}

#[tokio::test]
async fn a_receive_of_one_octet_takes_a_call_from_a_stream_and_leaves_the_next_whole() {
    assert_a_receive_leaves_the_next_call_whole(1);
}

#[tokio::test]
async fn a_receive_of_no_octets_takes_a_call_from_a_stream_and_leaves_the_next_whole() {
    assert_a_receive_leaves_the_next_call_whole(0);
}
