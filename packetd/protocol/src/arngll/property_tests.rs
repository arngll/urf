// SPDX-License-Identifier: MIT

//! Round-trip and never-panic properties of the ARNGLL codecs.

use proptest::prelude::*;

use super::beacon::{Beacon, MacCommand};
use super::frame::FrameInfo;
use crate::tests::strategy;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn a_beacon_parses_back(beacon in strategy::beacon()) {
        prop_assert_eq!(Beacon::parse(&beacon.encode()), Ok(beacon));
    }

    #[test]
    fn a_mac_command_parses_back(command in strategy::mac_command()) {
        prop_assert_eq!(MacCommand::parse(&command.encode()), Ok(command));
    }

    #[test]
    fn any_bytes_parse_or_are_refused_and_what_parses_displays(
        bytes in prop::collection::vec(any::<u8>(), 0..160),
    ) {
        if let Ok(beacon) = Beacon::parse(&bytes) {
            let _ = format!("{beacon:?}");
        }
        if let Ok(command) = MacCommand::parse(&bytes) {
            let _ = format!("{command:?}");
        }
        if let Ok(info) = FrameInfo::parse(&bytes) {
            let _ = format!("{info:?}");
        }
    }
}
