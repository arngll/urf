// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_name_is_a_letter_and_then_letters_and_digits_in_either_case() {
        for (text, name) in [
            ("todo", "todo"),
            ("Todo", "todo"),
            ("a1", "a1"),
            ("x", "x"),
            ("cur", "cur"),
            ("all", "all"),
            ("unseen", "unseen"),
        ] {
            assert_eq!(text.parse::<Name>().unwrap().as_str(), name);
        }
        assert_eq!("SEEN".parse::<Name>().unwrap(), Name::seen());
        assert_eq!(Name::seen().to_string(), "seen");
    }

    #[test]
    fn what_is_not_a_name_is_refused_with_the_reason() {
        for (text, why) in [
            ("1a", "a sequence's name is a letter followed by letters and digits, not \"1a\""),
            (
                "to-do",
                "a sequence's name is a letter followed by letters and digits, not \"to-do\"",
            ),
            ("été", "a sequence's name is a letter followed by letters and digits, not \"été\""),
            ("", "a sequence's name is a letter followed by letters and digits, not \"\""),
            ("new", "new is every message not in seen, and cannot name a sequence"),
            ("New", "new is every message not in seen, and cannot name a sequence"),
        ] {
            assert_eq!(text.parse::<Name>().unwrap_err().to_string(), why);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_name_reads_back_as_it_is_written(text in "[A-Za-z][A-Za-z0-9]{0,11}") {
            prop_assume!(!text.eq_ignore_ascii_case("new"));
            let name: Name = text.parse().unwrap();
            prop_assert_eq!(name.as_str(), text.to_ascii_lowercase());
            prop_assert_eq!(name.to_string().parse(), Ok(name));
        }

        #[test]
        fn any_text_is_a_name_or_is_refused(text in any::<String>()) {
            let _ = text.parse::<Name>();
        }
    }
}
