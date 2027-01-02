// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

fn name() -> impl Strategy<Value = Name> {
    let byte = any::<u8>().prop_filter("part of a word", |b| !b.is_ascii_whitespace());
    let character = any::<char>().prop_filter("part of a word", |c| !c.is_ascii_whitespace());
    let unit = prop_oneof![
        byte.clone().prop_map(|b| vec![b]),
        character.prop_map(|c| c.to_string().into_bytes()),
        prop::collection::vec(byte, 2..=3),
    ];
    prop::collection::vec(unit, 1..=10)
        .prop_map(|units| units.concat())
        .prop_filter("at most ten characters", |word| word.chars().count() <= 10)
        .prop_map(|word| Name(word.into()))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_name_keeps_its_octets_on_the_wire(name in name()) {
        let wire = BString::from(&name);
        let read = Name::parse(wire).unwrap();
        prop_assert_eq!(read.as_bstr(), name.as_bstr());
    }
}
