// SPDX-License-Identifier: ISC

use chat_api::v1;
use proptest::prelude::*;
use proptest::sample::select;

use super::{Conference, Kind, Life};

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
    fn a_link_state_comes_back(
        life in select(vec![
            Life::Idle,
            Life::Connecting,
            Life::Greeting,
            Life::Linked,
            Life::Answering,
        ]),
    ) {
        prop_assert_eq!(Life::try_from(v1::Life::from(life)).ok(), Some(life));
    }

    #[test]
    fn only_an_unspecified_link_state_is_refused(number in -1i32..16) {
        if let Ok(wire) = v1::Life::try_from(number) {
            let named = (wire != v1::Life::Unspecified).then_some(wire);
            prop_assert_eq!(Life::try_from(wire).ok().map(v1::Life::from), named);
        }
    }

    #[test]
    fn only_the_number_of_a_conference_is_read_as_one(number in 0u64..16) {
        let read = Conference::try_from(number).ok();
        prop_assert_eq!(read.map(Conference::number), (1..=2).contains(&number).then_some(number));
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
