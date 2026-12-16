// SPDX-License-Identifier: ISC

use futures_util::FutureExt;

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    Ring(u64),
    Packet(u64),
    Dropped(u64),
}

use Event::{Dropped, Packet, Ring};

fn opened(room: usize) -> (Opened<Event>, mpsc::Receiver<Event>, CancellationToken) {
    let (events, received) = mpsc::channel(room);
    let replaced = CancellationToken::new();
    (Opened { events, replaced: replaced.clone() }, received, replaced)
}

fn flushed(outbox: &mut Outbox<Event>, received: &mut mpsc::Receiver<Event>) -> Vec<Event> {
    let mut read = Vec::new();
    loop {
        let sent = outbox.send().now_or_never().is_some();
        while let Ok(event) = received.try_recv() {
            read.push(event);
        }
        if !sent {
            return read;
        }
    }
}

#[tokio::test]
async fn a_reader_that_falls_behind_loses_packets_and_no_ring_and_is_told_in_order() {
    let mut outbox = Outbox::new(Dropped);
    let (to, mut received, _) = opened(1);
    outbox.open(to);
    for n in 0..9 {
        outbox.offer(Packet(n));
    }
    outbox.keep(Ring(1));
    outbox.offer(Packet(99));
    let mut expected: Vec<Event> = (0..7).map(Packet).collect();
    expected.extend([Dropped(2), Ring(1), Dropped(1)]);
    assert_eq!(flushed(&mut outbox, &mut received), expected);
}

#[tokio::test]
async fn a_reader_that_catches_up_has_room_for_as_many_packets_again() {
    let mut outbox = Outbox::new(Dropped);
    let (to, mut received, _) = opened(1);
    outbox.open(to);
    for start in [0, 7, 14] {
        let packets: Vec<Event> = (start..start + 7).map(Packet).collect();
        for packet in &packets {
            outbox.offer(*packet);
        }
        assert_eq!(flushed(&mut outbox, &mut received), packets);
    }
}

#[tokio::test]
async fn what_arrives_with_nobody_reading_is_counted_and_the_next_reader_begins_with_it() {
    let mut outbox = Outbox::new(Dropped);
    outbox.offer(Packet(1));
    outbox.keep(Ring(1));
    outbox.offer(Packet(2));
    let (to, mut received, _) = opened(4);
    outbox.open(to);
    outbox.offer(Packet(3));
    assert_eq!(flushed(&mut outbox, &mut received), [Dropped(2), Packet(3)]);
}

#[tokio::test]
async fn a_new_reader_replaces_the_old_and_is_told_what_the_old_was_never_sent() {
    let mut outbox = Outbox::new(Dropped);
    let (first, _unread, first_replaced) = opened(1);
    outbox.open(first);
    outbox.offer(Packet(1));
    outbox.offer(Packet(2));
    assert!(!first_replaced.is_cancelled());
    let (second, mut received, second_replaced) = opened(1);
    outbox.open(second);
    assert!(first_replaced.is_cancelled() && !second_replaced.is_cancelled());
    assert_eq!(flushed(&mut outbox, &mut received), [Dropped(2)]);
}

#[tokio::test]
async fn a_reader_that_goes_leaves_nothing_queued_but_the_count() {
    let mut outbox = Outbox::new(Dropped);
    let (to, received, _) = opened(1);
    outbox.open(to);
    outbox.offer(Packet(1));
    outbox.keep(Ring(1));
    drop(received);
    outbox.send().await;
    assert!(outbox.is_done());
    outbox.offer(Packet(2));
    let (to, mut received, _) = opened(1);
    outbox.open(to);
    assert_eq!(flushed(&mut outbox, &mut received), [Dropped(2)]);
}
