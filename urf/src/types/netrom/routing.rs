// SPDX-License-Identifier: ISC

//! NET/ROM routing data types.
//!
//! [`Quality`] is the route-quality newtype.  NODES broadcast parsing and
//! encoding is in `codec::netrom::nodes`, not here.

#[cfg(any(feature = "full", feature = "packet-api"))]
use crate::station;
#[cfg(any(feature = "full", feature = "packet-api"))]
use crate::types::netrom::Alias;
#[cfg(any(feature = "full", feature = "packet-api"))]
use crate::types::port;

/// NET/ROM route quality (1–255).
///
/// Wraps [`NonZeroU8`](std::num::NonZeroU8): zero is not a valid
/// quality — it is a route withdrawal signal.  Use `Option<Quality>`
/// where withdrawal is possible.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct Quality(std::num::NonZeroU8);

impl Quality {
    /// The best there is.
    pub const MAX: Self = Self(std::num::NonZeroU8::new(255).unwrap());

    /// The highest quality a route learned from a neighbor can have.  A
    /// route that a neighbor advertises at 255 is taken as 254, so that a
    /// minimum quality of 255 admits only a node's own routes.
    pub const RELAYED_MAX: Self = Self(std::num::NonZeroU8::new(254).unwrap());

    pub const MIN: Self = Self(std::num::NonZeroU8::MIN);

    /// Create a quality value.  Returns `None` for zero (withdrawal).
    pub const fn new(value: u8) -> Option<Self> {
        match std::num::NonZeroU8::new(value) {
            Some(nz) => Some(Self(nz)),
            None => None,
        }
    }

    /// Get the raw `u8` value (always 1–255).
    pub const fn get(self) -> u8 {
        self.0.get()
    }

    /// What a route advertised at `advertised` is worth through a
    /// neighbor of quality `self`: `(self * advertised + 128) / 256`.
    pub fn through(self, advertised: Quality) -> Option<Quality> {
        let q = (u16::from(self.get()) * u16::from(advertised.get()) + 128) / 256;
        Self::new(q as u8)
    }

    /// Two thirds of this quality, and never less than 1: what a route
    /// is worth after the link it uses was lost.
    #[must_use]
    pub fn derated(self) -> Quality {
        Self::new(u8::try_from(u16::from(self.get()) * 2 / 3).unwrap_or(u8::MAX))
            .unwrap_or(Self::MIN)
    }
}

impl std::fmt::Display for Quality {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[cfg(any(feature = "full", feature = "packet-api"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination {
    pub station: station::Id,
    pub aliases: Vec<Alias>,
    pub neighbor: station::Id,
    pub quality: Quality,
    pub word: Word,
    pub port: port::Name,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Word {
    Netrom { obsolescence: Obsolescence },
    Inp3 { hops: u8, rtt: std::time::Duration },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Obsolescence {
    /// Configured: never aged out, never derated, never replaced.
    Locked,
    /// Broadcast intervals left before the route is forgotten.
    Count(std::num::NonZeroU8),
}

impl Obsolescence {
    pub fn count(broadcasts: u8) -> Option<Self> {
        std::num::NonZeroU8::new(broadcasts).map(Self::Count)
    }

    pub fn aged(self) -> Option<Self> {
        match self {
            Self::Locked => Some(Self::Locked),
            Self::Count(left) => Self::count(left.get() - 1),
        }
    }

    #[must_use]
    pub fn refreshed(self, heard: Self) -> Self {
        match self {
            Self::Locked => Self::Locked,
            Self::Count(_) => heard,
        }
    }
}

impl std::fmt::Display for Obsolescence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Locked => f.write_str("locked"),
            Self::Count(left) => write!(f, "{left}"),
        }
    }
}

#[cfg(feature = "full")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Neighbor {
    pub station: station::Id,
    pub port: port::Name,
    pub quality: Quality,
    pub locked: bool,
}

#[cfg(feature = "full")]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tables {
    pub destinations: Vec<Destination>,
    pub neighbors: Vec<Neighbor>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_new_zero_returns_none() {
        assert!(Quality::new(0).is_none());
    }

    #[test]
    fn quality_new_nonzero_returns_some() {
        let q = Quality::new(200).unwrap();
        assert_eq!(q.get(), 200);
    }

    #[test]
    fn a_route_through_a_neighbor_is_worth_the_product_of_their_qualities() {
        let q = |n| Quality::new(n).unwrap();
        assert_eq!(q(192).through(q(255)), Some(q(191)));
        assert_eq!(q(255).through(q(255)), Some(q(254)));
        assert_eq!(q(1).through(q(1)), None);
    }

    #[test]
    fn a_derated_route_is_worth_two_thirds_and_never_less_than_one() {
        let q = |n| Quality::new(n).unwrap();
        assert_eq!(q(255).derated(), q(170));
        assert_eq!(q(1).derated(), q(1));
    }

    #[test]
    fn a_locked_route_heard_again_stays_locked_and_a_counted_one_takes_what_was_heard() {
        let six = Obsolescence::count(6).unwrap();
        let two = Obsolescence::count(2).unwrap();
        assert_eq!(Obsolescence::Locked.refreshed(six), Obsolescence::Locked);
        assert_eq!(two.refreshed(six), six);
        assert_eq!(two.refreshed(Obsolescence::Locked), Obsolescence::Locked);
    }

    #[test]
    fn an_obsolescence_displays_as_its_count_or_as_locked() {
        assert_eq!(Obsolescence::count(6).unwrap().to_string(), "6");
        assert_eq!(Obsolescence::Locked.to_string(), "locked");
    }

    #[test]
    fn quality_max_is_255() {
        assert_eq!(Quality::MAX.get(), 255);
    }
}
