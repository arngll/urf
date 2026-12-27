// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn text_is_labeled_us_ascii_or_utf_8_when_it_is_that_and_else_with_the_configured_name() {
        let koi8 = "koi8-r".parse::<Charset>().unwrap();
        assert_eq!(koi8.label(b""), "us-ascii");
        assert_eq!(koi8.label(b"Tres bien"), "us-ascii");
        assert_eq!(koi8.label(b"\xC3\xA9"), "utf-8");
        assert_eq!(koi8.label(b"\xD4\xC5\xD3\xD4"), "koi8-r");
        assert_eq!(Charset::default().label(b"Tr\xE8s bien"), "iso-8859-1");
    }

    #[test]
    fn a_name_is_the_letters_digits_and_marks_that_mail_allows_in_one_at_most_40_of_them() {
        for name in ["iso-8859-1", "KOI8-R", "IBM850", "Shift_JIS", "ISO-8859-1-Windows-3.1+x"] {
            assert_eq!(name.parse::<Charset>().unwrap().to_string(), name);
        }
        assert_eq!("a".repeat(40).parse::<Charset>().unwrap().to_string(), "a".repeat(40));
        for name in ["", "latin 1", "koi8-r?", "x'y", "\"utf-8\"", "\u{e9}", "a=b", "a\r\nb"] {
            assert_eq!(name.parse::<Charset>(), Err(NotACharset), "{name:?}");
        }
        assert_eq!("a".repeat(41).parse::<Charset>(), Err(NotACharset));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_name_reads_back_as_it_was_written(name in "[A-Za-z0-9._+-]{1,40}") {
            let charset = name.parse::<Charset>().unwrap();
            prop_assert_eq!(charset.to_string(), name);
        }

        #[test]
        fn any_text_is_a_name_or_is_refused(text in any::<String>()) {
            let _ = text.parse::<Charset>();
        }
    }
}
