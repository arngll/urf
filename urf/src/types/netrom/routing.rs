// SPDX-License-Identifier: ISC

//! NET/ROM routing data types surviving in the session server.
//!
//! [`Quality`] is the route-quality newtype used for display and
//! configuration.  NODES broadcast parsing/encoding lives in the
//! protocol engine (ukza), not here.

#[cfg(feature = "full")]
use crate::types::{netrom::Alias, port, station};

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

    /// The most a route learned from a neighbor is worth: a route
    /// told as the best there is came through that neighbor, so it
    /// is taken one under, and a minimum quality of 255 admits only
    /// a node's own.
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
    pub fn derated(self) -> Quality {
        Self::new(u8::try_from(u16::from(self.get()) * 2 / 3).unwrap_or(u8::MAX))
            .unwrap_or(Self::MIN)
    }
}

impl From<Quality> for u8 {
    fn from(q: Quality) -> Self {
        q.0.get()
    }
}

impl std::fmt::Display for Quality {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[cfg(feature = "full")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination {
    pub station: station::Id,
    pub alias: Option<Alias>,
    pub neighbor: station::Id,
    pub quality: Quality,
    pub word: Word,
    pub port: port::Name,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Word {
    Netrom { obsolescence: u8 },
    Inp3 { hops: u8, rtt: std::time::Duration },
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
    fn quality_max_is_255() {
        assert_eq!(Quality::MAX.get(), 255);
    }
}
