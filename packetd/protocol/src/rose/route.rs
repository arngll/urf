// SPDX-License-Identifier: MIT

//! Where a ROSE address is reached: the static routes.
//!
//! A route is an X.121 address prefix, so many digits of it (the
//! mask), and the neighbors it is reached through, in the order to
//! try them (Linux `net/rose/rose_route.c`, `rose_get_neigh`).  The
//! longest prefix that matches wins.  Transit switching, a call
//! through this node to another, is a follow-up.
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

use super::address::RoseAddress;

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
    pub prefix: RoseAddress,
    /// How many digits of the prefix count.
    pub mask: Mask,
    /// The neighbors that reach them.
    pub neighbors: Vec<N>,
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
    pub fn add(&mut self, prefix: RoseAddress, mask: Mask, neighbor: N) {
        if let Some(route) = self.routes.iter_mut().find(|r| {
            r.mask == mask
                && r.prefix.nibbles()[..mask.digits()] == prefix.nibbles()[..mask.digits()]
        }) {
            if !route.neighbors.contains(&neighbor) {
                route.neighbors.push(neighbor);
            }
            return;
        }
        let at = self.routes.partition_point(|r| r.mask >= mask);
        self.routes.insert(
            at,
            Route {
                prefix,
                mask,
                neighbors: vec![neighbor],
            },
        );
    }

    /// The neighbors `address` is reached through, best route first,
    /// each in the order given.
    pub fn neighbors_for(&self, address: &RoseAddress) -> impl Iterator<Item = &N> {
        let digits = address.nibbles();
        self.routes
            .iter()
            .filter(move |r| r.prefix.nibbles()[..r.mask.digits()] == digits[..r.mask.digits()])
            .flat_map(|r| r.neighbors.iter())
    }

    /// Every route, longest mask first.
    pub fn iter(&self) -> impl Iterator<Item = &Route<N>> {
        self.routes.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn x121(s: &str) -> RoseAddress {
        RoseAddress::parse_str(s).unwrap()
    }

    fn mask(digits: u8) -> Mask {
        Mask::new(digits).unwrap()
    }

    #[test]
    fn a_mask_is_at_most_the_ten_digits_an_address_has() {
        assert_eq!(Mask::new(10).map(Mask::digits), Some(10));
        assert_eq!(Mask::new(0).map(Mask::digits), Some(0));
        assert_eq!(Mask::new(11), None);
    }

    #[test]
    fn the_longest_prefix_wins_and_neighbors_come_in_the_order_given() {
        let mut routes: Routes<&str> = Routes::default();
        routes.add(x121("2080000000"), mask(4), "VK2DOT");
        routes.add(x121("2080930000"), mask(6), "VK3XX");
        routes.add(x121("2080930000"), mask(6), "VK4YY");
        routes.add(x121("0000000000"), mask(0), "GATE");
        assert_eq!(
            routes
                .neighbors_for(&x121("2080931214"))
                .collect::<Vec<_>>(),
            vec![&"VK3XX", &"VK4YY", &"VK2DOT", &"GATE"]
        );
        assert_eq!(
            routes
                .neighbors_for(&x121("2080123456"))
                .collect::<Vec<_>>(),
            vec![&"VK2DOT", &"GATE"]
        );
        assert_eq!(
            routes
                .neighbors_for(&x121("3020123456"))
                .collect::<Vec<_>>(),
            vec![&"GATE"]
        );
        assert_eq!(
            routes.iter().map(|r| r.mask).collect::<Vec<_>>(),
            vec![mask(6), mask(4), mask(0)]
        );
    }

    #[test]
    fn a_neighbor_given_twice_for_one_route_is_there_once() {
        let mut routes: Routes<&str> = Routes::default();
        routes.add(x121("2080000000"), mask(4), "VK2DOT");
        routes.add(x121("2080999999"), mask(4), "VK2DOT");
        assert_eq!(routes.iter().count(), 1);
        assert_eq!(
            routes
                .neighbors_for(&x121("2080000001"))
                .collect::<Vec<_>>(),
            vec![&"VK2DOT"]
        );
    }
}
