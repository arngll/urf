// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;

use crate::types::station::{Id, Pattern};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Addresses {
    node: Id,
    further: BTreeSet<Id>,
}

impl Addresses {
    pub fn new(node: Id, further: BTreeSet<Id>) -> Self {
        Self { node, further }
    }

    pub fn node(&self) -> Id {
        self.node
    }

    pub fn contains(&self, address: Id) -> bool {
        address == self.node || self.further.contains(&address)
    }

    pub fn any_matches(&self, pattern: Pattern) -> bool {
        pattern.matches(&self.node) || self.further.iter().any(|address| pattern.matches(address))
    }
}

#[cfg(test)]
mod tests {
    use super::Addresses;
    use crate::types::station::Pattern;
    use crate::types::station::testing::id;

    fn kz2x() -> Addresses {
        Addresses::new(id("KZ2X-3"), [id("KZ2X-5"), id("W1ABC-7")].into())
    }

    fn any_ssid_of(call: &str) -> Pattern {
        Pattern { callsign: id(call).callsign(), ssid: None }
    }

    #[test]
    fn the_stations_addresses_are_the_nodes_and_the_further_ones_and_no_other() {
        let addresses = kz2x();
        assert_eq!(addresses.node(), id("KZ2X-3"));
        assert!(addresses.contains(id("KZ2X-3")));
        assert!(addresses.contains(id("KZ2X-5")));
        assert!(addresses.contains(id("W1ABC-7")));
        assert!(!addresses.contains(id("KZ2X")));
        assert!(!addresses.contains(id("W1ABC-5")));
    }

    #[test]
    fn a_pattern_open_in_its_ssid_is_met_by_any_address_with_its_callsign() {
        let addresses = kz2x();
        assert!(addresses.any_matches(any_ssid_of("KZ2X")));
        assert!(addresses.any_matches(any_ssid_of("W1ABC")));
        assert!(!addresses.any_matches(any_ssid_of("N7LEM")));
        assert!(addresses.any_matches(id("KZ2X-5").into()));
        assert!(!addresses.any_matches(id("KZ2X-6").into()));
    }
}
