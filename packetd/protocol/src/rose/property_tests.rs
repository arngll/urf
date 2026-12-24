// SPDX-License-Identifier: ISC

//! Round-trip and never-panic properties of the ROSE codecs, the
//! digipeater fields a user names an address in among them.

use bytes::Bytes;
use proptest::prelude::*;

use super::access::{self, Access};
use super::qualified::{Carried, Qualified};
use crate::tests::strategy;
use urf::types::rose::Address;
use urf::types::rose::testing::rose_address;
use urf::types::station;
use urf_protocol::ax25::Pid;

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
                any::<station::Id>(),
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

    #[test]
    fn a_frame_carried_in_qualified_data_reads_back(
        pid in any::<u8>(),
        data in prop::collection::vec(any::<u8>(), 0..300),
    ) {
        let frame = Carried { pid: Pid::from(pid), data: data.into() };
        prop_assert_eq!(Qualified::parse(frame.encode()), Qualified::Carried(frame));
    }

    #[test]
    fn any_qualified_data_carries_a_frame_or_is_kept_as_it_came(
        octets in prop::collection::vec(any::<u8>(), 0..300),
    ) {
        let octets = Bytes::from(octets);
        let kept = match Qualified::parse(octets.clone()) {
            Qualified::Carried(frame) => frame.encode(),
            Qualified::Other(data) => data,
        };
        prop_assert_eq!(kept, octets);
    }
}
