//! ARNGLL frame counters: a frame whose counter a peer has used is a
//! replay, and a station's own counter never repeats (ukza-3fe).
//!
//! A station's counter must not repeat across restarts, so it is
//! reserved ahead in storage: [`Own`] says when a new reservation must
//! be written, and nothing here writes it.
//!
//! Design: [arngll-security](../../../docs/design/arngll-security.md)

use std::collections::HashMap;
use std::num::NonZeroU32;

use crate::hamaddr::HamAddr;

/// The next counter each peer may use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Peers {
    next: HashMap<HamAddr, u64>,
}

impl Peers {
    /// Whether a secured frame from `src` with `counter`, whose MIC has
    /// checked, is fresh: not below the next counter `src` may use.
    /// A fresh frame's counter is used up.
    pub fn take(&mut self, src: HamAddr, counter: u32) -> bool {
        let fresh = self
            .next
            .get(&src)
            .is_none_or(|&next| u64::from(counter) >= next);
        if fresh {
            self.learn(src, counter);
        }
        fresh
    }

    /// What a beacon echoing a nonce this station sent says a peer's
    /// counter is: taken as where the peer is, below the table or not,
    /// which is how a station finds a peer again after its counter
    /// goes back.  Nothing else a peer says may set it back, or a
    /// frame replayed would open the frames after it to replay too.
    pub fn learn(&mut self, src: HamAddr, counter: u32) {
        self.next.insert(src, u64::from(counter) + 1);
    }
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
    pub fn resume(stored: u32, block: NonZeroU32) -> (Self, u32) {
        let own = Self {
            next: stored,
            reserved: stored.saturating_add(block.get()),
        };
        let store = own.reserved;
        (own, store)
    }

    /// The counter for the next secured frame, and a reservation to
    /// store before the frame is sent when this counter reaches the
    /// last one reserved.
    pub fn next(&mut self, block: NonZeroU32) -> Result<(u32, Option<u32>), Exhausted> {
        if self.next == u32::MAX {
            return Err(Exhausted);
        }
        let counter = self.next;
        let store = (counter == self.reserved).then(|| {
            self.reserved = self.reserved.saturating_add(block.get());
            self.reserved
        });
        self.next += 1;
        Ok((counter, store))
    }
}

#[cfg(test)]
mod tests {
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
}
