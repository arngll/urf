// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::facility::{Facilities, Failed};
use super::packet::{Lci, Packet, Unread};
use crate::codec::strategy;
use crate::types::rose::testing::rose_address;
use crate::types::station::testing;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_packet_parses_back(packet in strategy::rose_packet()) {
        prop_assert_eq!(Packet::parse(&packet.encode()), Ok(packet));
    }

    #[test]
    fn an_unread_packet_goes_out_as_it_came_but_for_its_channel(
        format in 0u8..16,
        came_on in 0u16..4096,
        goes_on in 0u16..4096,
        rest in prop::collection::vec(any::<u8>(), 1..160),
    ) {
        let on_channel = |channel: u16| {
            let [high, low] = channel.to_be_bytes();
            [&[(format << 4) | high, low], &rest[..]].concat()
        };
        let packet = Unread::parse(on_channel(came_on).into()).unwrap();
        prop_assert_eq!(packet.lci, Lci::try_from(came_on).unwrap());
        prop_assert_eq!(packet.on(Lci::try_from(goes_on).unwrap()), on_channel(goes_on));
    }

    #[test]
    fn any_bytes_are_an_unread_packet_or_are_refused(
        bytes in prop::collection::vec(any::<u8>(), 0..160),
    ) {
        let short = bytes.len() < 3;
        prop_assert_eq!(Unread::parse(bytes.into()).is_none(), short);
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
