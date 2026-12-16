// SPDX-License-Identifier: ISC

//! Round-trip and never-panic properties of the ROSE codecs, the
//! digipeater fields a user names an address in among them.

use proptest::prelude::*;

use super::access::{self, Access};
use crate::tests::strategy;
use urf::types::rose::Address;
use urf::types::rose::testing::rose_address;
use urf::types::station::testing;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn an_address_written_after_a_switch_reads_back(
        address in rose_address(),
        home in rose_address(),
    ) {
        let written = access::fields(address, home);
        prop_assert_eq!(
            Access::parse(&written).map(|access| access.address(home)),
            Ok(address)
        );
    }

    #[test]
    fn any_fields_after_a_switch_are_read_or_refused(
        fields in prop::collection::vec(
            prop_oneof![
                testing::any_id(),
                "[0-9]{1,6}".prop_map(|digits| urf::types::station::Id::try_from(digits.as_str())
                    .expect("digits are a callsign")),
            ],
            0..6,
        ),
        home in rose_address(),
    ) {
        if let Ok(access) = Access::parse(&fields) {
            let _ = format!("{} {:?}", access.address(home), access.digis);
        }
    }

    #[test]
    fn an_address_reads_back_as_it_displays(address in rose_address()) {
        prop_assert_eq!(Address::parse_str(&address.digits()), Ok(address));
    }

    #[test]
    fn any_text_is_an_address_or_is_refused_and_an_address_displays(text in ".{0,16}") {
        if let Ok(address) = Address::parse_str(&text) {
            let _ = format!("{address} {address:?}");
        }
    }
}
