// SPDX-License-Identifier: ISC

use super::*;

fn block(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n).unwrap()
}

fn n7lem() -> HamAddr {
    HamAddr::try_from_callsign("N7LEM").unwrap()
}

#[test]
fn a_counter_a_peer_has_used_or_one_below_it_is_a_replay() {
    let mut peers = Peers::default();
    assert!(peers.take(n7lem(), 5), "first heard");
    assert!(!peers.take(n7lem(), 5), "the same again");
    assert!(!peers.take(n7lem(), 4), "one below");
    assert!(peers.take(n7lem(), 9), "a gap is frames not heard");
    assert!(!peers.take(n7lem(), 6));
    let w1aw = HamAddr::try_from_callsign("W1AW").unwrap();
    assert!(peers.take(w1aw, 0), "each peer its own");
}

#[test]
fn a_peer_that_used_the_last_counter_is_heard_no_more_until_learned_again() {
    let mut peers = Peers::default();
    assert!(peers.take(n7lem(), u32::MAX));
    assert!(!peers.take(n7lem(), u32::MAX));
    assert!(!peers.take(n7lem(), 0));
    peers.learn(n7lem(), 0);
    assert!(!peers.take(n7lem(), 0), "what a beacon said is used");
    assert!(peers.take(n7lem(), 1));
}

#[test]
fn our_counter_resumes_where_storage_says_and_reserves_ahead_before_use() {
    let (mut own, store) = Own::resume(100, block(3));
    assert_eq!(store, 103);
    assert_eq!(own.next(block(3)), Ok((100, None)));
    assert_eq!(own.next(block(3)), Ok((101, None)));
    assert_eq!(own.next(block(3)), Ok((102, None)));
    assert_eq!(
        own.next(block(3)),
        Ok((103, Some(106))),
        "stored before 103 goes"
    );
    assert_eq!(own.next(block(3)), Ok((104, None)));
}

#[test]
fn our_counter_never_sends_the_last_value() {
    let (mut own, store) = Own::resume(u32::MAX - 2, block(10));
    assert_eq!(store, u32::MAX);
    assert_eq!(own.next(block(10)), Ok((u32::MAX - 2, None)));
    assert_eq!(own.next(block(10)), Ok((u32::MAX - 1, None)));
    assert_eq!(own.next(block(10)), Err(Exhausted));
    assert_eq!(own.next(block(10)), Err(Exhausted));
}
