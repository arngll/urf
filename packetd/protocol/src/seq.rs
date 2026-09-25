// SPDX-License-Identifier: MIT

//! Sequence numbers in a modular space, and the send window they
//! bound.
//!
//! Every numbered protocol here counts its frames modulo something:
//! AX.25 modulo 8 or 128 as the link negotiates, ROSE modulo 8,
//! NET/ROM modulo 256.  The arithmetic is the same in each -- the
//! next number, the distance between two, whether an acknowledgment
//! names something between V(A) and V(S) -- and so is the bookkeeping
//! of what was sent and not yet acknowledged, and of what arrived
//! ahead of its turn.  [`Seq`] is the number, [`Unacknowledged`] the
//! send window and [`ReceiveWindow`] the receive window; each protocol
//! says only what its modulus is.
//!
//! Design: [sequence-windows](../../docs/design/sequence-windows.md)

use std::collections::VecDeque;
use std::fmt;
use std::num::NonZeroU8;

/// A sequence space: how many numbers there are before they wrap.
pub trait Modulo: Copy + Eq + fmt::Debug {
    /// How many numbers the space has: 8, 128 or 256.
    fn count(self) -> u16;
}

/// Modulo 8: ROSE's sequence space, and AX.25 v2.0's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Mod8;

impl Modulo for Mod8 {
    fn count(self) -> u16 {
        8
    }
}

/// Modulo 256: NET/ROM's, the whole of a byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(crate) struct Mod256;

impl Modulo for Mod256 {
    fn count(self) -> u16 {
        256
    }
}

/// A sequence number, composed with its modulus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Seq<M: Modulo> {
    pub(crate) value: u8,
    pub(crate) modulus: M,
}

impl<M: Modulo> Seq<M> {
    /// `value` as a number in the space, while it is one.
    pub fn new(value: u8, modulus: M) -> Option<Self> {
        (u16::from(value) < modulus.count()).then_some(Self { value, modulus })
    }

    /// Zero for the given modulus.
    pub fn zero(modulus: M) -> Self {
        Self { value: 0, modulus }
    }

    /// The raw numeric value.
    pub fn value(self) -> u8 {
        self.value
    }

    /// The modulus this sequence number belongs to.
    pub fn modulus(self) -> M {
        self.modulus
    }

    /// Increment by 1, wrapping at the modulus.
    #[must_use]
    pub fn next(self) -> Self {
        self.advance(1)
    }

    /// Advance by `n`, wrapping at the modulus.
    #[must_use]
    pub fn advance(self, n: u8) -> Self {
        let m = self.modulus.count();
        Self {
            value: u8::try_from((u16::from(self.value) + u16::from(n)) % m)
                .expect("less than the modulus"),
            modulus: self.modulus,
        }
    }

    /// Modular distance from `other` to `self`: `(self - other) mod m`.
    pub fn distance_from(self, other: Self) -> u8 {
        debug_assert_eq!(self.modulus, other.modulus);
        let m = self.modulus.count();
        u8::try_from((u16::from(self.value) + m - u16::from(other.value)) % m)
            .expect("less than the modulus")
    }

    /// Whether `self` (as N(R)) satisfies `va <= self <= vs` in
    /// modular sequence space.
    ///
    /// This is the validity check for a received N(R) per AX.25
    /// section 4.3.3.3: "V(A) <= N(R) <= V(S)".
    pub fn in_window(self, va: Self, vs: Self) -> bool {
        debug_assert_eq!(self.modulus, va.modulus);
        debug_assert_eq!(self.modulus, vs.modulus);
        self.distance_from(va) <= vs.distance_from(va)
    }
}

impl<M: Modulo + Default> Seq<M> {
    /// `value` as a number in a space with one modulus, while it is
    /// one.
    pub fn at(value: u8) -> Option<Self> {
        Self::new(value, M::default())
    }
}

impl Seq<Mod256> {
    /// Every byte is a number modulo 256.
    pub const fn wire(value: u8) -> Self {
        Self {
            value,
            modulus: Mod256,
        }
    }
}

impl<M: Modulo> fmt::Display for Seq<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.value)
    }
}

/// A window: one to `MAX` pieces unacknowledged at once, `MAX` being
/// the protocol's bound, seven for ROSE and 127 for NET/ROM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Window<const MAX: u8>(NonZeroU8);

impl<const MAX: u8> Window<MAX> {
    /// The most the protocol allows.
    pub const MAX: Self = Self(NonZeroU8::new(MAX).expect("a window's bound is at least one"));

    /// A window of `frames`, if that is one to the bound.
    pub const fn new(frames: u8) -> Option<Self> {
        match NonZeroU8::new(frames) {
            Some(frames) if frames.get() <= MAX => Some(Self(frames)),
            _ => None,
        }
    }

    /// How many frames.
    pub const fn get(self) -> u8 {
        self.0.get()
    }
}

impl<const MAX: u8> From<Window<MAX>> for NonZeroU8 {
    fn from(window: Window<MAX>) -> Self {
        window.0
    }
}

impl<const MAX: u8> fmt::Display for Window<MAX> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// An acknowledgment that names nothing between V(A) and V(S).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unacknowledgeable;

/// What has been sent and not yet acknowledged, oldest first: the
/// pieces from V(A) up to V(S), and how many may be out at once.
///
/// The window is less than the modulus, so a number names one piece:
/// a construction with a window the modulus cannot hold is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unacknowledged<M: Modulo, T> {
    va: Seq<M>,
    vs: Seq<M>,
    held: VecDeque<T>,
    at_once: NonZeroU8,
}

impl<M: Modulo, T> Unacknowledged<M, T> {
    /// An empty window holding at most `at_once` pieces, while that
    /// is fewer than the modulus counts.
    pub fn new(modulus: M, at_once: NonZeroU8) -> Option<Self> {
        (u16::from(at_once.get()) < modulus.count()).then(|| Self {
            va: Seq::zero(modulus),
            vs: Seq::zero(modulus),
            held: VecDeque::new(),
            at_once,
        })
    }

    /// V(A): the oldest number not yet acknowledged.
    pub fn va(&self) -> Seq<M> {
        self.va
    }

    /// V(S): the number the next piece goes out with.
    pub fn vs(&self) -> Seq<M> {
        self.vs
    }

    /// How many pieces may be out at once.
    pub fn at_once(&self) -> NonZeroU8 {
        self.at_once
    }

    /// How many pieces are out.
    pub fn outstanding(&self) -> u8 {
        u8::try_from(self.held.len()).unwrap_or(u8::MAX)
    }

    /// Whether nothing is out.
    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// Whether the window holds as many as it may.
    pub fn is_full(&self) -> bool {
        self.outstanding() >= self.at_once.get()
    }

    /// Send `piece`: the number it goes out with, V(S) advanced past
    /// it; or the piece back when the window is full.
    pub fn send(&mut self, piece: T) -> Result<Seq<M>, T> {
        if self.is_full() {
            return Err(piece);
        }
        let ns = self.vs;
        self.held.push_back(piece);
        self.vs = self.vs.next();
        Ok(ns)
    }

    /// The far end has everything before `nr`: those pieces are
    /// dropped and V(A) is `nr`.  How many that was, or that `nr`
    /// names nothing between V(A) and V(S), in which case nothing
    /// changes.
    pub fn acknowledge(&mut self, nr: Seq<M>) -> Result<u8, Unacknowledgeable> {
        if !nr.in_window(self.va, self.vs) {
            return Err(Unacknowledgeable);
        }
        let count = nr.distance_from(self.va);
        self.held.drain(..usize::from(count));
        self.va = nr;
        Ok(count)
    }

    /// The pieces out, oldest first, each with the number it went
    /// out with.
    pub fn held(&self) -> impl Iterator<Item = (Seq<M>, &T)> {
        let va = self.va;
        self.held
            .iter()
            .enumerate()
            .map(move |(at, piece)| (va.advance(u8::try_from(at).unwrap_or(u8::MAX)), piece))
    }

    /// The oldest piece out, with its number.
    pub fn oldest(&self) -> Option<(Seq<M>, &T)> {
        self.held.front().map(|piece| (self.va, piece))
    }

    /// Take every piece back, oldest first, to go again from V(A):
    /// V(S) returns to V(A).
    pub fn withdraw(&mut self) -> VecDeque<T> {
        self.vs = self.va;
        std::mem::take(&mut self.held)
    }

    /// Nothing out and both numbers at zero, as a fresh window is.
    pub fn restart(&mut self) {
        self.va = Seq::zero(self.va.modulus);
        self.vs = self.va;
        self.held.clear();
    }

    /// Start counting from `seq`, for a test that wants the wrap.
    #[cfg(test)]
    pub(crate) fn skip_to(&mut self, seq: Seq<M>) {
        debug_assert!(self.held.is_empty());
        self.va = seq;
        self.vs = seq;
    }
}

/// The receive window: what arrived out of order, kept until the gap
/// before it fills, and handed out in sequence.
///
/// A ring of slots indexed by sequence number, so insert and take are
/// O(1).  Two cursors, and the difference between them matters.  `vr`
/// is V(R), one past the last frame received in sequence: what N(R)
/// reports, so a frame is acknowledged when it arrives, not when the
/// session gets round to it.  `read` is where the taker is up to.
/// What lies between them is what the taker has not taken, and when
/// that fills the ring the link says it is busy, which is what AX.25
/// has for a receiver that cannot take more.  Acknowledging late
/// instead is indistinguishable, to the far end, from having lost
/// the frame.  A taker that takes each frame as it arrives, as
/// NET/ROM does, keeps `read` at `vr`.
///
/// `read` and `high` form a half-open range `[read, high)` of
/// sequence numbers the window knows about.  When `read == high`, the
/// window is empty.  `vr` sits between them: at `high` when nothing
/// is missing, and at the hole when something is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiveWindow<M: Modulo, T> {
    /// Ring buffer slots, sized to the window.
    buf: Box<[Option<T>]>,
    /// Buffer index of the `read` slot.  Increments modulo capacity
    /// independently of the sequence modulus, avoiding aliasing.
    head: usize,
    /// First sequence number the taker has not taken.
    read: Seq<M>,
    /// V(R): one past the last frame received in sequence, which is
    /// what N(R) reports.
    vr: Seq<M>,
    /// One past the highest received sequence number.
    /// When `read == high`, the window is empty.
    high: Seq<M>,
    /// How many slots hold a frame.  A window with a hole in it has
    /// room for the frame that fills the hole, however far its extent
    /// reaches, so what says the receiver is full is this.
    held: usize,
}

impl<M: Modulo, T> ReceiveWindow<M, T> {
    /// An empty window `window_size` wide, expecting `initial_vr`.
    pub fn new(window_size: u8, initial_vr: Seq<M>) -> Self {
        Self {
            buf: std::iter::repeat_with(|| None)
                .take(usize::from(window_size))
                .collect(),
            head: 0,
            read: initial_vr,
            vr: initial_vr,
            high: initial_vr,
            held: 0,
        }
    }

    /// Buffer index for a sequence number.
    fn slot(&self, ns: Seq<M>) -> usize {
        (self.head + usize::from(ns.distance_from(self.read))) % self.buf.len()
    }

    /// Whether `ns` is within the window: at what the taker is up to
    /// or ahead of it by less than the window.  What is not is behind,
    /// an old copy.
    pub fn in_window(&self, ns: Seq<M>) -> bool {
        usize::from(ns.distance_from(self.read)) < self.buf.len()
    }

    /// Insert a frame at its sequence number.
    ///
    /// Returns `true` if the frame was buffered (new, within window).
    /// Returns `false` if the slot was already occupied (duplicate) or
    /// the sequence number is outside the window.
    pub fn insert(&mut self, ns: Seq<M>, item: T) -> bool {
        if !self.in_window(ns) {
            return false;
        }
        let slot = &mut self.buf[self.slot(ns)];
        if slot.is_some() {
            return false; // duplicate
        }
        *slot = Some(item);
        self.held += 1;
        // high is one past the highest received.
        let new_high = ns.next();
        if new_high.distance_from(self.read) > self.high.distance_from(self.read) {
            self.high = new_high;
        }
        // V(R) follows the run that has no hole in it: what arrived
        // in sequence is received, and is acknowledged as such.
        while self.vr != self.high && self.buf[self.slot(self.vr)].is_some() {
            self.vr = self.vr.next();
        }
        true
    }

    /// Take the next deliverable frame from the read end.
    ///
    /// Returns the frame if the slot the taker is up to is occupied,
    /// advancing `read` by one.  The caller loops until `None` to
    /// drain all contiguous frames.  V(R) does not move: the frame
    /// was acknowledged when it arrived.
    pub fn take_next(&mut self) -> Option<T> {
        let item = self.buf[self.head].take()?;
        self.held -= 1;
        self.head = (self.head + 1) % self.buf.len();
        self.read = self.read.next();
        Some(item)
    }

    /// How many slots are occupied.
    #[cfg(test)]
    pub(crate) fn occupancy(&self) -> usize {
        self.held
    }

    /// The sequence numbers held, for a test to check against V(R).
    #[cfg(test)]
    pub(crate) fn kept(&self) -> impl Iterator<Item = Seq<M>> + '_ {
        (0..self.buf.len())
            .filter(|&k| self.buf[(self.head + k) % self.buf.len()].is_some())
            .map(|k| self.read.advance(k as u8))
    }

    /// True if there is no room for another frame, which is what RNR
    /// tells the peer.
    pub fn is_full(&self) -> bool {
        self.held == self.buf.len()
    }

    /// The frame at the head, if the head is occupied: what
    /// `take_next` would hand out, so a caller can decide whether to
    /// take it.
    pub fn peek(&self) -> Option<&T> {
        self.buf[self.head].as_ref()
    }

    /// Where the taker is up to: the oldest frame it has not taken.
    pub fn read(&self) -> Seq<M> {
        self.read
    }

    /// V(R): what N(R) reports, one past the last frame received in
    /// sequence, whether or not the taker has read it.
    pub fn vr(&self) -> Seq<M> {
        self.vr
    }

    /// One past the highest received sequence number.
    pub fn high(&self) -> Seq<M> {
        self.high
    }

    /// True if any slot in `[read, high)` is empty: something between
    /// what the taker is up to and the highest frame received has not
    /// arrived.
    pub fn has_gap(&self) -> bool {
        let len = usize::from(self.high.distance_from(self.read));
        (0..len).any(|k| self.buf[(self.head + k) % self.buf.len()].is_none())
    }

    /// Window size (number of slots).
    pub fn capacity(&self) -> usize {
        self.buf.len()
    }
}

#[cfg(kani)]
mod proofs;

#[cfg(test)]
mod tests {
    use super::*;

    fn seq8(value: u8) -> Seq<Mod8> {
        Seq::at(value).unwrap()
    }

    #[test]
    fn a_number_wraps_at_its_modulus() {
        assert_eq!(seq8(7).next(), seq8(0));
        assert_eq!(seq8(6).advance(3), seq8(1));
        assert_eq!(Seq::wire(255).next(), Seq::wire(0));
        assert_eq!(Seq::<Mod8>::at(8), None);
        assert_eq!(Seq::<Mod256>::at(255), Some(Seq::wire(255)));
    }

    #[test]
    fn distance_counts_forward_from_the_other_number() {
        assert_eq!(seq8(1).distance_from(seq8(6)), 3);
        assert_eq!(seq8(6).distance_from(seq8(1)), 5);
        assert_eq!(Seq::wire(2).distance_from(Seq::wire(250)), 8);
    }

    #[test]
    fn an_acknowledgment_is_in_the_window_from_va_to_vs_inclusive() {
        let (va, vs) = (seq8(6), seq8(1));
        assert!(seq8(6).in_window(va, vs));
        assert!(seq8(7).in_window(va, vs));
        assert!(seq8(0).in_window(va, vs));
        assert!(seq8(1).in_window(va, vs));
        assert!(!seq8(2).in_window(va, vs));
        assert!(!seq8(5).in_window(va, vs));
    }

    #[test]
    fn a_window_as_wide_as_the_modulus_is_refused() {
        assert!(Unacknowledged::<Mod8, ()>::new(Mod8, NonZeroU8::new(8).unwrap()).is_none());
        assert!(Unacknowledged::<Mod8, ()>::new(Mod8, NonZeroU8::new(7).unwrap()).is_some());
    }

    #[test]
    fn pieces_go_out_numbered_from_vs_until_the_window_is_full() {
        let mut window =
            Unacknowledged::<Mod8, &str>::new(Mod8, NonZeroU8::new(2).unwrap()).unwrap();
        assert_eq!(window.send("a"), Ok(seq8(0)));
        assert_eq!(window.send("b"), Ok(seq8(1)));
        assert_eq!(window.send("c"), Err("c"));
        assert_eq!(
            (window.va(), window.vs(), window.outstanding()),
            (seq8(0), seq8(2), 2)
        );
        assert_eq!(
            window.held().collect::<Vec<_>>(),
            vec![(seq8(0), &"a"), (seq8(1), &"b")]
        );
        assert_eq!(window.oldest(), Some((seq8(0), &"a")));
    }

    #[test]
    fn an_acknowledgment_drops_what_it_names_and_the_rest_stay() {
        let mut window =
            Unacknowledged::<Mod8, &str>::new(Mod8, NonZeroU8::new(3).unwrap()).unwrap();
        for piece in ["a", "b", "c"] {
            window.send(piece).unwrap();
        }
        assert_eq!(
            window.acknowledge(seq8(0)),
            Ok(0),
            "V(A) itself acknowledges nothing"
        );
        assert_eq!(window.acknowledge(seq8(2)), Ok(2));
        assert_eq!(window.held().collect::<Vec<_>>(), vec![(seq8(2), &"c")]);
        assert_eq!(
            window.acknowledge(seq8(4)),
            Err(Unacknowledgeable),
            "past V(S)"
        );
        assert_eq!(
            window.acknowledge(seq8(1)),
            Err(Unacknowledgeable),
            "behind V(A)"
        );
        assert_eq!((window.va(), window.vs()), (seq8(2), seq8(3)));
        assert_eq!(window.acknowledge(seq8(3)), Ok(1));
        assert!(window.is_empty());
    }

    #[test]
    fn withdrawing_takes_everything_back_to_go_again_from_va() {
        let mut window =
            Unacknowledged::<Mod8, &str>::new(Mod8, NonZeroU8::new(7).unwrap()).unwrap();
        for piece in ["a", "b", "c"] {
            window.send(piece).unwrap();
        }
        window.acknowledge(seq8(1)).unwrap();
        assert_eq!(window.withdraw(), VecDeque::from(["b", "c"]));
        assert_eq!(
            (window.va(), window.vs(), window.outstanding()),
            (seq8(1), seq8(1), 0)
        );
        window.restart();
        assert_eq!((window.va(), window.vs()), (seq8(0), seq8(0)));
    }

    #[test]
    fn a_window_of_one_wraps_the_whole_space_one_piece_at_a_time() {
        let mut window = Unacknowledged::<Mod8, u8>::new(Mod8, NonZeroU8::new(1).unwrap()).unwrap();
        for round in 0..10u8 {
            let ns = window.send(round).unwrap();
            assert_eq!(ns, seq8(round % 8));
            assert_eq!(window.send(99), Err(99));
            assert_eq!(window.acknowledge(ns.next()), Ok(1));
        }
    }

    mod theorems {
        use super::*;
        use proptest::prelude::*;

        #[derive(Debug, Clone)]
        enum Step {
            Send,
            Acknowledge(u8),
        }

        fn step() -> impl Strategy<Value = Step> {
            prop_oneof![Just(Step::Send), (0..8u8).prop_map(Step::Acknowledge)]
        }

        proptest! {
            #[test]
            fn what_is_out_is_exactly_va_to_vs_and_never_more_than_the_window(
                at_once in 1..8u8,
                steps in proptest::collection::vec(step(), 1..64),
            ) {
                let mut window = Unacknowledged::<Mod8, u8>::new(Mod8, NonZeroU8::new(at_once).unwrap()).unwrap();
                let mut sent = 0u8;
                for step in steps {
                    match step {
                        Step::Send => {
                            if let Ok(ns) = window.send(sent) {
                                prop_assert_eq!(ns.value(), sent % 8);
                                sent = sent.wrapping_add(1);
                            }
                        }
                        Step::Acknowledge(nr) => {
                            let _ = window.acknowledge(seq8(nr));
                        }
                    }
                    prop_assert_eq!(window.outstanding(), window.vs().distance_from(window.va()));
                    prop_assert!(window.outstanding() <= at_once);
                    let numbered: Vec<u8> = window.held().map(|(ns, piece)| (ns.value(), *piece)).map(|(ns, piece)| { prop_assert_eq!(ns, piece % 8); Ok(ns) }).collect::<Result<_, _>>()?;
                    prop_assert_eq!(numbered.len(), usize::from(window.outstanding()));
                }
            }
        }
    }

    // --- the receive window ---

    fn window(size: u8, at: Seq<Mod8>) -> ReceiveWindow<Mod8, &'static str> {
        ReceiveWindow::new(size, at)
    }

    /// Drain all contiguous frames (test helper).
    fn drain_all(w: &mut ReceiveWindow<Mod8, &'static str>) -> Vec<&'static str> {
        std::iter::from_fn(|| w.take_next()).collect()
    }

    /// First contiguous gap in `[read, high)` (test helper).
    fn gap(w: &ReceiveWindow<Mod8, &str>) -> Option<(Seq<Mod8>, Seq<Mod8>)> {
        let len = w.high.distance_from(w.read) as usize;
        let mut gap_start = None;
        for k in 0..len {
            let idx = (w.head + k) % w.buf.len();
            if w.buf[idx].is_none() {
                if gap_start.is_none() {
                    gap_start = Some(k);
                }
            } else if let Some(s) = gap_start {
                return Some((w.read.advance(s as u8), w.read.advance(k as u8)));
            }
        }
        gap_start.map(|s| (w.read.advance(s as u8), w.high))
    }

    #[test]
    fn in_order_delivery() {
        let mut w = window(4, seq8(0));
        assert!(w.insert(seq8(0), "a"));
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0], "a");
        assert_eq!(w.read(), seq8(1));
    }

    #[test]
    fn out_of_order_buffered_then_drained() {
        let mut w = window(4, seq8(0));
        // Receive frame 1 before frame 0.
        assert!(w.insert(seq8(1), ""));
        assert!(w.take_next().is_none(), "gap at 0, nothing to deliver");

        // Now receive frame 0 — fills the gap.
        assert!(w.insert(seq8(0), "a"));
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 2);
        assert_eq!(delivered[0], "a");
        assert_eq!(delivered[1], "");
        assert_eq!(w.read(), seq8(2));
    }

    #[test]
    fn duplicate_rejected() {
        let mut w = window(4, seq8(0));
        assert!(w.insert(seq8(0), "a"));
        assert!(!w.insert(seq8(0), "dup"));
    }

    #[test]
    fn outside_window_rejected() {
        let mut w = window(4, seq8(0));
        // Window is [0, 1, 2, 3]. Seq 4 is outside.
        assert!(!w.insert(seq8(4), "far"));
    }

    #[test]
    fn full_window() {
        let mut w = window(3, seq8(0));
        assert!(w.insert(seq8(0), "a"));
        assert!(w.insert(seq8(1), ""));
        assert!(w.insert(seq8(2), "c"));
        assert!(w.is_full());
        assert_eq!(w.occupancy(), 3);
    }

    #[test]
    fn drain_partial_run() {
        let mut w = window(4, seq8(0));
        assert!(w.insert(seq8(0), "a"));
        assert!(w.insert(seq8(2), "c"));
        // Only frame 0 is contiguous.
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0], "a");
        assert_eq!(w.read(), seq8(1));
        // Frame 2 is still buffered.
        assert_eq!(w.occupancy(), 1);
    }

    #[test]
    fn wrapping_sequence() {
        // Mod-8: seq wraps at 7 → 0.
        let mut w = window(4, seq8(6));
        assert!(w.insert(seq8(6), "a"));
        assert!(w.insert(seq8(7), ""));
        assert!(w.insert(seq8(0), "c")); // wrapped
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 3);
        assert_eq!(w.read(), seq8(1));
    }

    #[test]
    fn gap_for_srej() {
        let mut w = window(4, seq8(0));
        assert!(w.insert(seq8(0), "a"));
        assert!(w.insert(seq8(2), "c"));
        assert!(w.insert(seq8(3), "d"));
        // Drain frame 0, leaving gap at 1.
        drain_all(&mut w);
        assert_eq!(gap(&w), Some((seq8(1), seq8(2))));
    }

    #[test]
    fn high_is_one_past_highest_received() {
        let mut w = window(4, seq8(0));
        // Empty: high == low.
        assert_eq!(w.high(), seq8(0));
        assert_eq!(w.read(), seq8(0));

        w.insert(seq8(0), "a");
        assert_eq!(w.high(), seq8(1)); // one past 0

        w.insert(seq8(2), "c");
        assert_eq!(w.high(), seq8(3)); // one past 2
    }

    #[test]
    fn empty_window_has_no_gaps() {
        let w = window(4, seq8(0));
        assert_eq!(w.read(), w.high());
        assert!(!w.has_gap());
    }

    #[test]
    fn has_gap_in_order_no_gap() {
        let mut w = window(4, seq8(0));
        w.insert(seq8(0), "a");
        assert!(!w.has_gap());
        w.insert(seq8(1), "");
        assert!(!w.has_gap());
    }

    #[test]
    fn has_gap_out_of_order() {
        let mut w = window(4, seq8(0));
        w.insert(seq8(1), "");
        assert!(w.has_gap()); // missing seq 0
    }

    #[test]
    fn has_gap_after_drain() {
        // Drain advances low.  Verify has_gap still works
        // with the shifted ring index.
        let mut w = window(4, seq8(0));
        w.insert(seq8(0), "a");
        w.insert(seq8(2), "c");
        w.take_next(); // drain seq 0, low → 1
        assert!(w.has_gap()); // seq 1 still missing
    }

    #[test]
    fn has_gap_wrapping() {
        // Window near modulus boundary.
        let mut w = window(4, seq8(6));
        w.insert(seq8(6), "a");
        w.insert(seq8(0), "c"); // wraps
        assert!(w.has_gap()); // seq 7 missing
        w.insert(seq8(7), "");
        assert!(!w.has_gap()); // all filled
    }

    #[test]
    fn gap_before_wrap() {
        // low=5, receive 5 and 7 — gap at 6 (before the wrap).
        let mut w = window(4, seq8(5));
        w.insert(seq8(5), "five");
        w.insert(seq8(7), "seven");
        assert!(w.has_gap());
        assert_eq!(gap(&w), Some((seq8(6), seq8(7))));
        // Drain only seq 5.
        assert_eq!(w.take_next().unwrap(), "five");
        assert!(w.take_next().is_none()); // blocked by gap at 6
    }

    #[test]
    fn gap_after_wrap() {
        // low=7, receive 7 and 1 — gap at 0 (just after the wrap).
        let mut w = window(4, seq8(7));
        w.insert(seq8(7), "seven");
        w.insert(seq8(1), "one");
        assert!(w.has_gap());
        assert_eq!(gap(&w), Some((seq8(0), seq8(1))));
        assert_eq!(w.take_next().unwrap(), "seven");
        assert!(w.take_next().is_none()); // blocked by gap at 0
    }

    #[test]
    fn gap_spanning_modulus_boundary() {
        // low=6, receive seq 6 and seq 1 — gap spans the wrap
        // (seq 7 and seq 0 are both missing).
        let mut w = window(4, seq8(6));
        w.insert(seq8(6), "six");
        w.insert(seq8(1), "one");
        assert!(w.has_gap());
        assert_eq!(gap(&w), Some((seq8(7), seq8(1))));
        // Drain seq 6, then blocked by the gap at 7.
        assert_eq!(w.take_next().unwrap(), "six");
        assert!(w.take_next().is_none());
        // Fill 7 and 0, drain the whole run.
        w.insert(seq8(7), "seven");
        w.insert(seq8(0), "zero");
        assert!(!w.has_gap());
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 3);
        assert_eq!(delivered[0], "seven");
        assert_eq!(delivered[1], "zero");
        assert_eq!(delivered[2], "one");
        assert_eq!(w.read(), seq8(2));
    }

    #[test]
    fn gap_across_modulus_wrap() {
        // Window spans the Mod8 wrap: low=6, receive 6 and 0,
        // frame 7 is lost.  Verify gap detection, first_gap,
        // and drain all work correctly across the boundary.
        let mut w = window(4, seq8(6));
        w.insert(seq8(6), "six");
        w.insert(seq8(0), "zero");
        // Gap at seq 7 — the wrap point.
        assert!(w.has_gap());
        assert_eq!(gap(&w), Some((seq8(7), seq8(0))));
        // Can only drain seq 6 (gap blocks at 7).
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0], "six");
        assert_eq!(w.read(), seq8(7));
        // Fill the gap.
        w.insert(seq8(7), "seven");
        assert!(!w.has_gap());
        // Now drain 7 and 0.
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 2);
        assert_eq!(delivered[0], "seven");
        assert_eq!(delivered[1], "zero");
        assert_eq!(w.read(), seq8(1));
    }

    #[test]
    fn slot_no_aliasing_when_capacity_not_dividing_modulus() {
        // window_size=3, Mod8: capacity doesn't divide modulus.
        // Window at low=6 covers [6, 7, 0].  All three must map
        // to distinct buffer slots.
        let mut w = window(3, seq8(6));
        assert!(w.insert(seq8(6), "six"));
        assert!(w.insert(seq8(7), "seven"));
        assert!(w.insert(seq8(0), "zero"));
        // All three inserted — no aliasing.
        assert_eq!(w.occupancy(), 3);
        assert!(w.is_full());
        // Drain in order.
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 3);
        assert_eq!(delivered[0], "six");
        assert_eq!(delivered[1], "seven");
        assert_eq!(delivered[2], "zero");
    }
}
