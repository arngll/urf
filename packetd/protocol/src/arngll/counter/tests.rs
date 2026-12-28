// SPDX-License-Identifier: ISC

use super::*;
use urf::arngll::testing::ham;

fn block(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n).unwrap()
}

fn n7lem() -> HamAddr {
    ham("N7LEM")
}

fn nonce(octet: u8) -> Nonce {
    Nonce::new(&[octet]).unwrap()
}

#[test]
fn a_counter_a_peer_has_used_or_one_below_it_is_a_replay() {
    let mut peers = Peers::default();
    assert!(peers.take(n7lem(), 5), "first heard");
    assert!(!peers.take(n7lem(), 5), "the same again");
    assert!(!peers.take(n7lem(), 4), "one below");
    assert!(peers.take(n7lem(), 9), "a gap is frames not heard");
    assert!(!peers.take(n7lem(), 6));
    let w1aw = ham("W1AW");
    assert!(peers.take(w1aw, 0), "each peer its own");
}

#[test]
fn a_peer_that_used_the_last_counter_is_heard_no_more_until_learned_again() {
    let mut peers = Peers::default();
    assert!(peers.take(n7lem(), u32::MAX));
    assert!(!peers.take(n7lem(), u32::MAX));
    assert!(!peers.take(n7lem(), 0));
    let now = Instant::now();
    let nonce = peers.ask(n7lem(), || nonce(1), now).unwrap();
    assert!(peers.answered(n7lem(), 0, &nonce, now));
    assert!(!peers.take(n7lem(), 0), "what a beacon said is used");
    assert!(peers.take(n7lem(), 1));
}

#[test]
fn a_beacon_sets_a_counter_back_once_and_only_with_the_nonce_asked_of_its_sender() {
    let mut peers = Peers::default();
    let now = Instant::now();
    assert!(peers.take(n7lem(), 9));
    assert!(!peers.answered(n7lem(), 3, &nonce(1), now), "nobody asked");
    assert_eq!(peers.ask(n7lem(), || nonce(1), now), Some(nonce(1)));
    assert!(!peers.answered(n7lem(), 3, &nonce(2), now), "another nonce");
    assert!(!peers.answered(ham("W1AW"), 3, &nonce(1), now), "another station");
    assert!(peers.answered(n7lem(), 3, &nonce(1), now));
    assert!(!peers.answered(n7lem(), 3, &nonce(1), now), "the nonce is spent");
    assert!(!peers.take(n7lem(), 3));
    assert!(peers.take(n7lem(), 4));
}

#[test]
fn a_fresh_frame_ends_the_asking_and_a_replay_does_not() {
    let mut peers = Peers::default();
    let now = Instant::now();
    assert!(peers.take(n7lem(), 5));
    assert!(peers.ask(n7lem(), || nonce(1), now).is_some());
    assert!(!peers.take(n7lem(), 5));
    assert_eq!(peers.ask(n7lem(), || nonce(2), now), None, "the ask stands");
    assert!(peers.take(ham("W1AW"), 0));
    assert_eq!(peers.ask(n7lem(), || nonce(2), now), None, "another station's frame");
    assert!(peers.take(n7lem(), 6));
    assert!(!peers.answered(n7lem(), 0, &nonce(1), now));
    assert_eq!(peers.ask(n7lem(), || nonce(2), now), Some(nonce(2)));
}

#[test]
fn an_ask_nobody_answers_is_forgotten_after_a_minute() {
    let mut peers = Peers::default();
    let t0 = Instant::now();
    assert!(peers.ask(n7lem(), || nonce(1), t0).is_some());
    let last = t0 + ASK_LIFETIME - Duration::from_secs(1);
    assert_eq!(peers.ask(n7lem(), || nonce(2), last), None, "the ask stands");
    assert!(!peers.answered(n7lem(), 0, &nonce(1), t0 + ASK_LIFETIME));
    assert_eq!(peers.ask(n7lem(), || nonce(2), t0 + ASK_LIFETIME), Some(nonce(2)));
    assert_eq!(peers.asked.len(), 1, "the old one is not kept");

    // Asking about one peer sweeps the asks about the others.
    assert!(peers.ask(ham("W1AW"), || nonce(3), t0 + ASK_LIFETIME).is_some());
    assert_eq!(peers.asked.len(), 2);
    assert!(peers.ask(ham("K1ABC"), || nonce(4), t0 + 2 * ASK_LIFETIME).is_some());
    assert_eq!(peers.asked.len(), 1, "only the ask just made stands");
}

#[test]
fn our_counter_resumes_where_storage_says_and_reserves_ahead_before_use() {
    let (mut own, store) = Own::resume(100, block(3));
    assert_eq!(store, 103);
    assert_eq!(own.next(block(3)), Ok((100, None)));
    assert_eq!(own.next(block(3)), Ok((101, None)));
    assert_eq!(own.next(block(3)), Ok((102, None)));
    assert_eq!(own.next(block(3)), Ok((103, Some(106))), "stored before 103 goes");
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
