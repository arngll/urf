// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn each_control_character_in_a_subject_is_a_space() {
        assert_eq!(Subject::from("x\r/EX\rK 1").as_str(), "x /EX K 1");
        assert_eq!(Subject::from("Hi\r\nthere").as_str(), "Hi  there");
        assert_eq!(Subject::from("a\tb\0c\u{1b}\u{7f}\u{85}").as_str(), "a b c   ");
    }

    #[test]
    fn a_subject_is_otherwise_the_text_it_was_made_of() {
        assert_eq!(Subject::from("  Grüße, 73 ").as_str(), "  Grüße, 73 ");
        assert_eq!(Subject::from("").as_str(), "");
    }

    #[test]
    fn a_subject_read_from_json_has_no_control_character() {
        let subject: Subject = serde_json::from_str(r#""x\r/EX\rK 1""#).unwrap();
        assert_eq!(subject.as_str(), "x /EX K 1");
        assert_eq!(serde_json::to_string(&subject).unwrap(), r#""x /EX K 1""#);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn no_subject_has_a_control_character(text in r"[\x00-\x20a-z\x7f-\xa0]{0,40}") {
            prop_assert!(!Subject::from(text).as_str().contains(char::is_control));
        }

        #[test]
        fn text_without_a_control_character_is_the_subject_unchanged(text in r"\PC{0,40}") {
            let subject = Subject::from(text.as_str());
            prop_assert_eq!(subject.as_str(), text);
        }
    }
}
