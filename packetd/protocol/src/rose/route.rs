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

use urf::types::rose::{Address, Prefix};

/// A route: the addresses `prefix` begins are reached through
/// `neighbors`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route<N> {
    /// The address prefix.
    pub prefix: Prefix,
    /// The neighbors that reach them.
    pub neighbors: Vec<N>,
}

impl<N> Route<N> {
    fn matches(&self, address: &Address) -> bool {
        self.prefix == address.prefix(self.prefix.digits())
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
    /// Reach `prefix` through `neighbor`; a route already there for
    /// that prefix gains the neighbor, after those it has.
    pub fn add(&mut self, prefix: Prefix, neighbor: N) {
        if let Some(route) = self.routes.iter_mut().find(|r| r.prefix == prefix) {
            if !route.neighbors.contains(&neighbor) {
                route.neighbors.push(neighbor);
            }
            return;
        }
        let at = self.routes.partition_point(|r| r.prefix.digits() >= prefix.digits());
        self.routes.insert(at, Route { prefix, neighbors: vec![neighbor] });
    }

    /// The neighbors `address` is reached through, best route first,
    /// each in the order given.
    pub fn neighbors_for(&self, address: &Address) -> impl Iterator<Item = &N> {
        let address = *address;
        self.routes.iter().filter(move |r| r.matches(&address)).flat_map(|r| r.neighbors.iter())
    }

    /// Every route, longest mask first.
    pub fn iter(&self) -> impl Iterator<Item = &Route<N>> {
        self.routes.iter()
    }
}

#[cfg(test)]
mod tests;
