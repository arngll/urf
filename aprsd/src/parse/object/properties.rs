// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn any_place_object_or_item_is_read_or_refused(data in any::<Vec<u8>>()) {
        let _ = parse_place(&data);
        let _ = parse_object(&data);
        let _ = parse_item(&data);
    }

    #[test]
    fn objects_and_items_give_their_name_state_place_and_comment(
        name in "[A-Za-z0-9]{3,9}", live in any::<bool>(), compressed in any::<bool>(), comment in crate::strategy::text(),
    ) {
        let (place, pos) = if compressed {
            ("/!!!!!!!!>   ", Position::new(90.0, -180.0))
        } else {
            ("4900.00N/07200.00W>", Position::new(49.0, -72.0))
        };
        let item = format!("{name}{}{place}", if live { '!' } else { '_' });
        let object = format!("{name:<9}{}010000z{place}", if live { '*' } else { '_' });
        let reported = |report: &str| [report.as_bytes(), &comment[..]].concat();
        let (item, object) = (reported(&item), reported(&object));
        let expected = Object {
            name: ObjectName::parse(&name).unwrap(),
            state: if live { ObjState::Live } else { ObjState::Killed },
            pos, symbol: Symbol::try_from(*b"/>").unwrap(), comment,
        };
        prop_assert_eq!(parse_item(&item).ok(), Some(Payload::Item(expected.clone())));
        prop_assert_eq!(parse_object(&object).ok(), Some(Payload::Object(expected)));
    }
}
