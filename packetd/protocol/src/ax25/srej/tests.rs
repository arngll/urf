// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::*;
use crate::tests::strategy;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn the_frames_an_srej_lists_read_back_in_order(
        (modulus, first, count) in strategy::modulus()
            .prop_flat_map(|modulus| (Just(modulus), 0..modulus.value(), 1..modulus.value())),
    ) {
        let first = Seq::wrapping(first, modulus);
        let missing: Vec<Seq> = (0..count).map(|n| first.advance(n)).collect();
        let list = Selected::list(missing[1..].iter().copied());
        prop_assert_eq!(Selected::read(first, &list), Selected::Frames(missing));
    }

    #[test]
    fn any_octets_after_an_srej_are_a_list_or_unreadable(
        modulus in strategy::modulus(),
        octets in prop::collection::vec(any::<u8>(), 0..8),
    ) {
        let below_the_number = match modulus {
            Modulus::Mod8 => 0b0001_1111,
            Modulus::Mod128 => 0b0000_0001,
        };
        let unreadable = octets.iter().any(|octet| octet & below_the_number != 0);
        let info = Bytes::from(octets);
        let selected = Selected::read(Seq::wrapping(0, modulus), &info);
        prop_assert_eq!(selected == Selected::Unreadable(info), unreadable);
    }
}
