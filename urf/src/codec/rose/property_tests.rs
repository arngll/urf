// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::facility::{Facilities, Failed};
use super::packet::Packet;
use crate::codec::strategy;
use crate::types::rose::testing::rose_address;
use crate::types::station::testing;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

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
    fn a_failed_station_parses_back(call in testing::any_id(), address in rose_address()) {
        let failed = Failed { call, address };
        prop_assert_eq!(Failed::parse(&failed.encode()), Ok(Some(failed)));
    }

    #[test]
    fn any_bytes_parse_or_are_refused_and_what_parses_displays(
        bytes in prop::collection::vec(any::<u8>(), 0..160),
    ) {
        if let Ok(packet) = Packet::parse(&bytes) {
            let _ = format!("{packet:?}");
        }
        if let Ok((facilities, _)) = Facilities::parse(&bytes) {
            let _ = format!("{facilities:?}");
        }
    }
}
