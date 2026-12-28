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

fn learns(peers: &mut Peers, peer: HamAddr, counter: u32) {
    let now = Instant::now();
    let nonce = peers.ask(peer, || nonce(0), now).unwrap();
    assert!(peers.answered(peer, counter, &nonce, now));
}

#[test]
fn a_counter_a_peer_has_used_or_one_below_it_is_a_replay() {
    let mut peers = Peers::default();
    learns(&mut peers, n7lem(), 5);
    assert_eq!(peers.take(n7lem(), 5), Err(NotFresh::Used), "the beacon's own");
    assert_eq!(peers.take(n7lem(), 4), Err(NotFresh::Used), "one below");
    assert_eq!(peers.take(n7lem(), 9), Ok(()), "a gap is frames not heard");
    assert_eq!(peers.take(n7lem(), 6), Err(NotFresh::Used));
    let w1aw = ham("W1AW");
    learns(&mut peers, w1aw, 0);
    assert_eq!(peers.take(w1aw, 1), Ok(()), "each peer its own");
}

#[test]
fn a_frame_acknowledged_lately_is_told_from_one_never_taken() {
    let mut peers = Peers::default();
    learns(&mut peers, n7lem(), 0);
    for counter in [2, 3] {
        assert_eq!(peers.take(n7lem(), counter), Ok(()));
        peers.acknowledged(n7lem(), counter);
    }
    assert_eq!(peers.take(n7lem(), 2), Err(NotFresh::Repeat));
    assert_eq!(peers.take(n7lem(), 3), Err(NotFresh::Repeat));
    assert_eq!(peers.take(n7lem(), 1), Err(NotFresh::Used));
    let w1aw = ham("W1AW");
    learns(&mut peers, w1aw, 5);
    assert_eq!(peers.take(w1aw, 3), Err(NotFresh::Used));

    for counter in 4..=66 {
        assert_eq!(peers.take(n7lem(), counter), Ok(()));
        peers.acknowledged(n7lem(), counter);
    }
    assert_eq!(peers.take(n7lem(), 2), Err(NotFresh::Used), "64 are remembered");
    assert_eq!(peers.take(n7lem(), 3), Err(NotFresh::Repeat));
}

#[test]
fn nothing_is_fresh_from_a_peer_until_a_beacon_says_where_its_counter_is() {
    let mut peers = Peers::default();
    let now = Instant::now();
    assert_eq!(peers.take(n7lem(), 5), Err(NotFresh::Unknown));
    let asked = peers.ask(n7lem(), || nonce(1), now).unwrap();
    assert_eq!(peers.take(n7lem(), 6), Err(NotFresh::Unknown), "asked and not answered");
    assert!(!peers.answered(n7lem(), 7, &nonce(2), now), "another nonce");
    assert_eq!(peers.take(n7lem(), 8), Err(NotFresh::Unknown));
    assert!(peers.answered(n7lem(), 7, &asked, now));
    assert_eq!(peers.take(n7lem(), 6), Err(NotFresh::Used));
    assert_eq!(peers.take(n7lem(), 8), Ok(()));
    assert_eq!(peers.take(ham("W1AW"), 9), Err(NotFresh::Unknown));
}

#[test]
fn a_peer_that_used_the_last_counter_is_heard_no_more_until_learned_again() {
    let mut peers = Peers::default();
    learns(&mut peers, n7lem(), u32::MAX);
    assert_eq!(peers.take(n7lem(), u32::MAX), Err(NotFresh::Used));
    assert_eq!(peers.take(n7lem(), 0), Err(NotFresh::Used));
    let now = Instant::now();
    let nonce = peers.ask(n7lem(), || nonce(1), now).unwrap();
    assert!(peers.answered(n7lem(), 0, &nonce, now));
    assert_eq!(peers.take(n7lem(), 0), Err(NotFresh::Used), "what a beacon said is used");
    assert_eq!(peers.take(n7lem(), 1), Ok(()));
}

#[test]
fn a_beacon_sets_a_counter_back_once_and_only_with_the_nonce_asked_of_its_sender() {
    let mut peers = Peers::default();
    let now = Instant::now();
    learns(&mut peers, n7lem(), 9);
    assert!(!peers.answered(n7lem(), 3, &nonce(1), now), "nobody asked");
    assert_eq!(peers.ask(n7lem(), || nonce(1), now), Some(nonce(1)));
    assert!(!peers.answered(n7lem(), 3, &nonce(2), now), "another nonce");
    assert!(!peers.answered(ham("W1AW"), 3, &nonce(1), now), "another station");
    assert!(peers.answered(n7lem(), 3, &nonce(1), now));
    assert!(!peers.answered(n7lem(), 3, &nonce(1), now), "the nonce is spent");
    assert_eq!(peers.take(n7lem(), 3), Err(NotFresh::Used));
    assert_eq!(peers.take(n7lem(), 4), Ok(()));
}

#[test]
fn a_fresh_frame_ends_the_asking_and_a_replay_does_not() {
    let mut peers = Peers::default();
    let now = Instant::now();
    learns(&mut peers, n7lem(), 5);
    learns(&mut peers, ham("W1AW"), 0);
    assert!(peers.ask(n7lem(), || nonce(1), now).is_some());
    assert_eq!(peers.take(n7lem(), 5), Err(NotFresh::Used));
    assert_eq!(peers.ask(n7lem(), || nonce(2), now), None, "the ask stands");
    assert_eq!(peers.take(ham("W1AW"), 1), Ok(()));
    assert_eq!(peers.ask(n7lem(), || nonce(2), now), None, "another station's frame");
    assert_eq!(peers.take(n7lem(), 6), Ok(()));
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
    assert_eq!(peers.peers.len(), 1, "the old one is not kept");

    // Asking about one peer sweeps the asks about the others.
    assert!(peers.ask(ham("W1AW"), || nonce(3), t0 + ASK_LIFETIME).is_some());
    assert_eq!(peers.peers.len(), 2);
    assert!(peers.ask(ham("K1ABC"), || nonce(4), t0 + 2 * ASK_LIFETIME).is_some());
    assert_eq!(peers.peers.len(), 1, "only the ask just made stands");
}

#[test]
fn a_peers_counter_is_kept_while_it_is_asked_and_when_the_ask_is_forgotten() {
    let mut peers = Peers::default();
    let t0 = Instant::now();
    learns(&mut peers, n7lem(), 5);
    assert!(peers.ask(n7lem(), || nonce(1), t0).is_some());
    assert_eq!(peers.take(n7lem(), 5), Err(NotFresh::Used));
    assert!(peers.ask(ham("W1AW"), || nonce(2), t0 + ASK_LIFETIME).is_some());
    assert_eq!(peers.take(n7lem(), 5), Err(NotFresh::Used));
    assert_eq!(peers.take(n7lem(), 6), Ok(()));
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
