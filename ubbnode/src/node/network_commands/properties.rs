// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_called_node_is_an_address_or_a_station(
        address in rose::testing::rose_address(), id in any::<station::Id>(),
    ) {
        prop_assert_eq!(CalledNode::parse(address.to_string().as_bytes()).ok(), Some(CalledNode::At(address)));
        prop_assert_eq!(CalledNode::parse(id.to_string().as_bytes()).ok(), Some(CalledNode::Named(id)));
    }

    #[test]
    fn any_octets_name_a_node_or_are_refused(bytes in any::<Vec<u8>>()) {
        let _ = CalledNode::parse(&bytes);
    }
}
