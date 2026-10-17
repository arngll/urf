// SPDX-License-Identifier: ISC

//! Round-trip and never-panic properties of the ROSE codecs, the
//! digipeater fields a user names an address in among them.

use proptest::prelude::*;

use super::access::{self, Access};
use super::facility::{Facilities, Failed};
use super::packet::Packet;
use crate::tests::strategy;
use urf::types::rose::Address;
use urf::types::station::testing;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn an_address_written_after_a_switch_reads_back(
        address in strategy::rose_address(),
        home in strategy::rose_address(),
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
        home in strategy::rose_address(),
    ) {
        if let Ok(access) = Access::parse(&fields) {
            let _ = format!("{} {:?}", access.address(home), access.digis);
        }
    }

    #[test]
    fn an_address_reads_back_as_it_displays(address in strategy::rose_address()) {
        prop_assert_eq!(Address::parse_str(&address.digits()), Ok(address));
    }

    #[test]
    fn a_packet_parses_back(packet in strategy::rose_packet()) {
        prop_assert_eq!(Packet::parse(&packet.encode()), Ok(packet));
    }

    #[test]
    fn facilities_parse_back(facilities in strategy::facilities()) {
        let bytes = facilities.encode();
        prop_assert_eq!(Facilities::parse(&bytes), Ok((facilities, &[][..])));
    }

    #[test]
    fn a_failed_station_parses_back(call in testing::any_id(), address in strategy::rose_address()) {
        let failed = Failed { call, address };
        prop_assert_eq!(Failed::parse(&failed.encode()), Ok(Some(failed)));
    }

    #[test]
    fn any_bytes_parse_or_are_refused_and_what_parses_displays(
        bytes in prop::collection::vec(any::<u8>(), 0..160),
        text in ".{0,16}",
    ) {
        if let Ok(packet) = Packet::parse(&bytes) {
            let _ = format!("{packet:?}");
        }
        if let Ok((facilities, _)) = Facilities::parse(&bytes) {
            let _ = format!("{facilities:?}");
        }
        if let Ok(address) = Address::parse_str(&text) {
            let _ = format!("{address} {address:?}");
        }
    }
}
