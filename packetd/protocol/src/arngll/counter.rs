//! ARNGLL frame counters: the peers' refuse a replay, and a station's
//! own never repeats (ukza-3fe).
//!
//! A station's counter must not repeat across restarts, so it is
//! reserved ahead in storage: [`Own`] says when a new reservation must
//! be written, and nothing here writes it.
//!
//! Design: [arngll-security](../../../docs/design/arngll-security.md)

use std::collections::HashMap;

use crate::hamaddr::HamAddr;

/// The next counter each peer may use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Peers {
    next: HashMap<HamAddr, u32>,
}

impl Peers {
    /// Whether a secured frame from `src` with `counter`, whose MIC has
    /// checked, is fresh: not below the next counter `src` may use.
    /// A fresh frame's counter is used up.
    pub fn take(&mut self, _src: HamAddr, _counter: u32) -> bool {
        true
    }

    /// What a beacon request, or a beacon echoing our nonce, says a
    /// peer's counter is: taken as where the peer is, below the table
    /// or not, which is how a station finds a peer again after it
    /// changes its key.
    pub fn learn(&mut self, _src: HamAddr, _counter: u32) {}
}

/// A station's own counter was used to its end: no secured frame may
/// be sent until the key changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exhausted;

/// A station's own frame counter, reserved ahead in storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Own {
    next: u32,
    reserved: u32,
}

impl Own {
    /// Resume from `stored`, a counter no frame has used, reserving
    /// `block` ahead: the counter, and the reservation to store before
    /// any frame is sent.
    pub fn resume(stored: u32, _block: u32) -> (Self, u32) {
        (
            Self {
                next: stored,
                reserved: stored,
            },
            stored,
        )
    }

    /// The counter for the next secured frame, and a reservation to
    /// store before the frame is sent when this counter reaches the
    /// last one reserved.
    pub fn next(&mut self, _block: u32) -> Result<(u32, Option<u32>), Exhausted> {
        Err(Exhausted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n7lem() -> HamAddr {
        HamAddr::try_from_callsign("N7LEM").unwrap()
    }

    #[test]
    #[ignore = "ukza-3fe.3"]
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
    #[ignore = "ukza-3fe.3"]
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
    #[ignore = "ukza-3fe.3"]
    fn our_counter_resumes_where_storage_says_and_reserves_ahead_before_use() {
        let (mut own, store) = Own::resume(100, 3);
        assert_eq!(store, 103);
        assert_eq!(own.next(3), Ok((100, None)));
        assert_eq!(own.next(3), Ok((101, None)));
        assert_eq!(own.next(3), Ok((102, None)));
        assert_eq!(own.next(3), Ok((103, Some(106))), "stored before 103 goes");
        assert_eq!(own.next(3), Ok((104, None)));
    }

    #[test]
    #[ignore = "ukza-3fe.3"]
    fn our_counter_never_sends_the_last_value() {
        let (mut own, store) = Own::resume(u32::MAX - 2, 10);
        assert_eq!(store, u32::MAX);
        assert_eq!(own.next(10), Ok((u32::MAX - 2, None)));
        assert_eq!(own.next(10), Ok((u32::MAX - 1, None)));
        assert_eq!(own.next(10), Err(Exhausted));
        assert_eq!(own.next(10), Err(Exhausted));
    }
}
