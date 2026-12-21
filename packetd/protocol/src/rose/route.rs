// SPDX-License-Identifier: ISC

//! Where a ROSE address is reached: the static routes.
//!
//! A route is an X.121 address prefix, so many digits of it (the
//! mask), and the neighbors it is reached through, in the order to
//! try them (Linux `net/rose/rose_route.c`, `rose_get_neigh`).  The
//! longest prefix that matches wins.  Transit switching, a call
//! through this node to another, is a follow-up.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use urf::types::rose::Address;

use super::state::Workarounds;

/// How many digits of a prefix a route matches on: none, for a
/// route that takes everything, to all ten of an X.121 address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Mask(u8);

impl Mask {
    /// `digits` as a mask, while it is no more than an address has.
    pub fn new(digits: u8) -> Option<Self> {
        (digits <= 10).then_some(Self(digits))
    }

    /// How many digits it matches on.
    pub fn digits(self) -> usize {
        usize::from(self.0)
    }
}

/// A route: the addresses whose first `mask` digits are `prefix`'s
/// are reached through `neighbors`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route<N> {
    /// The address prefix.
    pub prefix: Address,
    /// How many digits of the prefix count.
    pub mask: Mask,
    /// The neighbors that reach them.
    pub neighbors: Vec<N>,
    pub workarounds: Workarounds,
}

impl<N> Route<N> {
    fn matches(&self, address: &Address) -> bool {
        self.prefix.agrees_with(address, self.mask.digits())
    }
}

/// The static routes, longest mask first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Routes<N> {
    routes: Vec<Route<N>>,
}

impl<N> Default for Routes<N> {
    fn default() -> Self {
        Self { routes: Vec::new() }
    }
}

impl<N: PartialEq> Routes<N> {
    /// Reach `prefix` under `mask` digits through `neighbor`; a
    /// route already there for that prefix and mask gains the
    /// neighbor, after those it has.
    pub fn add(&mut self, prefix: Address, mask: Mask, neighbor: N, workarounds: Workarounds) {
        let there = |r: &&mut Route<N>| r.mask == mask && r.matches(&prefix);
        if let Some(route) = self.routes.iter_mut().find(there) {
            route.workarounds |= workarounds;
            if !route.neighbors.contains(&neighbor) {
                route.neighbors.push(neighbor);
            }
            return;
        }
        let at = self.routes.partition_point(|r| r.mask >= mask);
        self.routes.insert(at, Route { prefix, mask, neighbors: vec![neighbor], workarounds });
    }

    /// The neighbors `address` is reached through, best route first,
    /// each in the order given.
    pub fn neighbors_for(&self, address: &Address) -> impl Iterator<Item = &N> {
        self.matching(*address).flat_map(|r| r.neighbors.iter())
    }

    pub fn workarounds_for(&self, address: &Address) -> Workarounds {
        self.matching(*address).next().map_or(Workarounds::empty(), |longest| longest.workarounds)
    }

    fn matching(&self, address: Address) -> impl Iterator<Item = &Route<N>> {
        self.routes.iter().filter(move |r| r.matches(&address))
    }

    /// Every route, longest mask first.
    pub fn iter(&self) -> impl Iterator<Item = &Route<N>> {
        self.routes.iter()
    }
}

#[cfg(test)]
mod tests;
