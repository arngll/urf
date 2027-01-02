// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn an_object_name_parses_back(text in crate::strategy::object_name()) {
        let name = ObjectName(text);
        prop_assert_eq!(ObjectName::parse(name.as_str()), Ok(name));
    }

    #[test]
    fn any_text_is_an_object_name_or_is_refused(text in "(?s:.*)") {
        let expected = (1..=9).contains(&text.len()) && text.is_ascii()
            && !text.chars().any(char::is_control) && !text.ends_with(' ');
        prop_assert_eq!(ObjectName::parse(&text).is_ok(), expected);
    }
}
