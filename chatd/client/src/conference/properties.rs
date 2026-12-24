// SPDX-License-Identifier: ISC

use proptest::prelude::*;
use proptest::sample::select;
use station_api::v1;

use super::{Conference, Kind};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_conference_and_a_kind_come_back(
        conference in select(vec![Conference::Chat, Conference::Convers]),
        kind in select(vec![Kind::Line, Kind::Action, Kind::Notice]),
    ) {
        prop_assert_eq!(
            Conference::try_from(v1::Conference::from(conference)).ok(),
            Some(conference)
        );
        prop_assert_eq!(Kind::try_from(v1::Kind::from(kind)).ok(), Some(kind));
    }

    #[test]
    fn only_an_unspecified_conference_or_kind_is_refused(number in -1i32..16) {
        if let Ok(wire) = v1::Conference::try_from(number) {
            let named = (wire != v1::Conference::Unspecified).then_some(wire);
            prop_assert_eq!(Conference::try_from(wire).ok().map(v1::Conference::from), named);
        }
        if let Ok(wire) = v1::Kind::try_from(number) {
            let named = (wire != v1::Kind::Unspecified).then_some(wire);
            prop_assert_eq!(Kind::try_from(wire).ok().map(v1::Kind::from), named);
        }
    }
}
