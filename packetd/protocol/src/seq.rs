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
mod tests;
