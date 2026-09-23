// SPDX-License-Identifier: MIT

//! Sequence numbers in a modular space, and the send window they
//! bound.
//!
//! Every numbered protocol here counts its frames modulo something:
//! AX.25 modulo 8 or 128 as the link negotiates, ROSE modulo 8,
//! NET/ROM modulo 256.  The arithmetic is the same in each -- the
//! next number, the distance between two, whether an acknowledgment
//! names something between V(A) and V(S) -- and so is the bookkeeping
//! of what was sent and not yet acknowledged.  [`Seq`] is the number
//! and [`Unacknowledged`] the send window; each protocol says only
//! what its modulus is.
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
}
