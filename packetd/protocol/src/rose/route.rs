// SPDX-License-Identifier: MIT

//! Where a ROSE address is reached: the static routes.
//!
//! A route is an X.121 address prefix, so many digits of it (the
//! mask), and the neighbours it is reached through, in the order to
//! try them (Linux `net/rose/rose_route.c`, `rose_get_neigh`).  The
//! longest prefix that matches wins.  Transit switching, a call
//! through this node to another, is a follow-up.
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

use super::address::RoseAddress;

/// A route: the addresses whose first `mask` digits are `prefix`'s
/// are reached through `neighbours`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route<N> {
    pub prefix: RoseAddress,
    pub mask: u8,
    pub neighbours: Vec<N>,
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
    /// Reach `prefix` under `mask` digits (0 to 10) through
    /// `neighbour`; a route already there for that prefix and mask
    /// gains the neighbour, after those it has.
    pub fn add(&mut self, prefix: RoseAddress, mask: u8, neighbour: N) {
        let mask = mask.min(10);
        if let Some(route) = self.routes.iter_mut().find(|r| {
            r.mask == mask
                && r.prefix.digits()[..usize::from(mask)] == prefix.digits()[..usize::from(mask)]
        }) {
            if !route.neighbours.contains(&neighbour) {
                route.neighbours.push(neighbour);
            }
            return;
        }
        let at = self.routes.partition_point(|r| r.mask >= mask);
        self.routes.insert(
            at,
            Route {
                prefix,
                mask,
                neighbours: vec![neighbour],
            },
        );
    }

    /// The neighbours `address` is reached through, best route first,
    /// each in the order given.
    pub fn neighbours_for(&self, address: &RoseAddress) -> impl Iterator<Item = &N> {
        let digits = address.digits();
        self.routes
            .iter()
            .filter(move |r| {
                r.prefix.digits()[..usize::from(r.mask)] == digits[..usize::from(r.mask)]
            })
            .flat_map(|r| r.neighbours.iter())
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

    #[test]
    fn the_longest_prefix_wins_and_neighbours_come_in_the_order_given() {
        let mut routes: Routes<&str> = Routes::default();
        routes.add(x121("2080000000"), 4, "VK2DOT");
        routes.add(x121("2080930000"), 6, "VK3XX");
        routes.add(x121("2080930000"), 6, "VK4YY");
        routes.add(x121("0000000000"), 0, "GATE");
        assert_eq!(
            routes
                .neighbours_for(&x121("2080931214"))
                .collect::<Vec<_>>(),
            vec![&"VK3XX", &"VK4YY", &"VK2DOT", &"GATE"]
        );
        assert_eq!(
            routes
                .neighbours_for(&x121("2080123456"))
                .collect::<Vec<_>>(),
            vec![&"VK2DOT", &"GATE"]
        );
        assert_eq!(
            routes
                .neighbours_for(&x121("3020123456"))
                .collect::<Vec<_>>(),
            vec![&"GATE"]
        );
        assert_eq!(
            routes.iter().map(|r| r.mask).collect::<Vec<_>>(),
            vec![6, 4, 0]
        );
    }

    #[test]
    fn a_neighbour_given_twice_for_one_route_is_there_once() {
        let mut routes: Routes<&str> = Routes::default();
        routes.add(x121("2080000000"), 4, "VK2DOT");
        routes.add(x121("2080999999"), 4, "VK2DOT");
        assert_eq!(routes.iter().count(), 1);
        assert_eq!(
            routes
                .neighbours_for(&x121("2080000001"))
                .collect::<Vec<_>>(),
            vec![&"VK2DOT"]
        );
    }
}
