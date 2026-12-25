// SPDX-License-Identifier: ISC

use crate::rose::Address;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Addresses {
    node: Address,
    coverage: Vec<Address>,
}

impl Addresses {
    pub fn new(node: Address, coverage: Vec<Address>) -> Self {
        Self { node, coverage }
    }

    pub fn node(&self) -> Address {
        self.node
    }

    pub fn contains(&self, address: Address) -> bool {
        address == self.node || self.coverage.contains(&address)
    }
}

#[cfg(test)]
mod tests {
    use super::Addresses;
    use crate::rose::Address;

    fn address(digits: &str) -> Address {
        Address::parse_str(digits).unwrap()
    }

    #[test]
    fn the_stations_addresses_are_the_nodes_and_those_it_covers_and_no_other() {
        let coverage = vec![address("3100123457"), address("2043651001")];
        let addresses = Addresses::new(address("3100123456"), coverage);
        assert_eq!(addresses.node(), address("3100123456"));
        assert!(addresses.contains(address("3100123456")));
        assert!(addresses.contains(address("3100123457")));
        assert!(addresses.contains(address("2043651001")));
        assert!(!addresses.contains(address("3100123458")));
        assert!(!addresses.contains(address("2043123456")));
    }
}
