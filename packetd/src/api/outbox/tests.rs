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

fn opened(room: usize) -> (Outbox<Event>, mpsc::Receiver<Event>) {
    let (events, received) = mpsc::channel(room);
    (Outbox::new(events, Dropped), received)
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
    let (mut outbox, mut received) = opened(1);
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
    let (mut outbox, mut received) = opened(1);
    for start in [0, 7, 14] {
        let packets: Vec<Event> = (start..start + 7).map(Packet).collect();
        for packet in &packets {
            outbox.offer(*packet);
        }
        assert_eq!(flushed(&mut outbox, &mut received), packets);
    }
}

#[tokio::test]
async fn a_reader_that_goes_leaves_nothing_queued_and_nothing_more_is() {
    let (mut outbox, received) = opened(1);
    outbox.offer(Packet(1));
    outbox.keep(Ring(1));
    assert!(!outbox.is_done());
    drop(received);
    outbox.send().await;
    assert!(outbox.is_done());
    outbox.offer(Packet(2));
    outbox.keep(Ring(2));
    assert!(outbox.is_done());
}
