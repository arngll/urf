// SPDX-License-Identifier: ISC

use std::fmt;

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

/// A sequence number together with its modulus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Seq<M: Modulo> {
    value: u8,
    modulus: M,
}

impl<M: Modulo> Seq<M> {
    /// `value` as a sequence number, or `None` if it is out of range.
    pub fn new(value: u8, modulus: M) -> Option<Self> {
        (u16::from(value) < modulus.count()).then_some(Self { value, modulus })
    }

    pub fn wrapping(value: u8, modulus: M) -> Self {
        let value =
            u8::try_from(u16::from(value) % modulus.count()).expect("less than the modulus");
        Self { value, modulus }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SequenceNumbers {
    pub send: u8,
    pub receive: u8,
    pub acknowledged: u8,
}

impl SequenceNumbers {
    pub fn new<M: Modulo>(send: Seq<M>, receive: Seq<M>, acknowledged: Seq<M>) -> Self {
        Self { send: send.value(), receive: receive.value(), acknowledged: acknowledged.value() }
    }
}

impl<M: Modulo + Default> Seq<M> {
    /// `value` as a sequence number in a space with one modulus, or `None`
    /// if it is out of range.
    pub fn at(value: u8) -> Option<Self> {
        Self::new(value, M::default())
    }
}

impl<M: Modulo> fmt::Display for Seq<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.value)
    }
}
