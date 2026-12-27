// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::*;

const SHIPPED: [&str; 3] = [
    include_str!("../bbs/definitions/bbs.kdl"),
    include_str!("../node/definitions/station.kdl"),
    include_str!("../session/mode/definitions/chat.kdl"),
];

fn value_type() -> impl Strategy<Value = ValueType> {
    prop::sample::select(vec![
        ValueType::Int,
        ValueType::Word,
        ValueType::Text,
        ValueType::Station,
        ValueType::Date,
        ValueType::MsgList,
        ValueType::Area,
        ValueType::Bool,
        ValueType::Command,
    ])
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_text_is_definitions_or_is_refused(
        text in any::<String>(),
        file in 0..SHIPPED.len(),
        cut in any::<prop::sample::Index>(),
    ) {
        let _ = Definitions::parse(&text);
        let shipped = SHIPPED[file];
        let mut at = cut.index(shipped.len() + 1);
        while !shipped.is_char_boundary(at) {
            at -= 1;
        }
        let _ = Definitions::parse(&shipped[..at]);
    }

    #[test]
    fn any_text_is_a_value_or_is_refused(
        kind in value_type(),
        text in prop::collection::vec(any::<u8>(), 0..40),
    ) {
        let _ = kind.parse(&text);
    }
}
