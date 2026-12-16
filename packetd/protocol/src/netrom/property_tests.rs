// SPDX-License-Identifier: ISC

//! Round-trip and never-panic properties of the NET/ROM codecs.

use proptest::prelude::*;

use super::inp3::{Rif, RttMessage};
use crate::tests::strategy;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn a_rif_parses_back(rif in strategy::rif()) {
        prop_assert_eq!(Rif::parse(&rif.encode()), Ok(rif));
    }

    #[test]
    fn an_rtt_message_parses_back(message in strategy::rtt_message()) {
        prop_assert_eq!(RttMessage::parse(&message.encode()), Ok(message));
    }

    #[test]
    fn any_bytes_parse_or_are_refused_and_what_parses_displays(
        bytes in prop::collection::vec(any::<u8>(), 0..300),
    ) {
        if let Ok(rif) = Rif::parse(&bytes) {
            let _ = format!("{rif:?}");
        }
        if let Ok(message) = RttMessage::parse(&bytes) {
            let _ = format!("{message:?}");
        }
    }
}
