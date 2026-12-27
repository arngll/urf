// SPDX-License-Identifier: ISC

use std::str::FromStr;

use bstr::{BStr, BString, ByteSlice};
use unicode_width::UnicodeWidthChar;

pub fn one_line(text: impl AsRef<[u8]>) -> BString {
    let blanked = |octet: &u8| if octet.is_ascii_control() { b' ' } else { *octet };
    BString::from(text.as_ref().iter().map(blanked).collect::<Vec<u8>>())
}

pub fn word(text: &[u8]) -> Option<&[u8]> {
    let text = text.trim_ascii();
    let in_a_word = |octet: &u8| octet.is_ascii_graphic() || !octet.is_ascii();
    (!text.is_empty() && text.iter().all(in_a_word)).then_some(text)
}

pub fn parse<T: FromStr>(text: &[u8]) -> Option<T> {
    std::str::from_utf8(text).ok()?.parse().ok()
}

pub fn between(before: &str, text: impl AsRef<[u8]>, after: &str) -> BString {
    [before.as_bytes(), text.as_ref(), after.as_bytes()].concat().into()
}

fn widths(text: &BStr) -> impl Iterator<Item = (usize, usize)> {
    text.utf8_chunks().flat_map(|chunk| {
        let valid = chunk.valid().chars().map(|ch| (ch.len_utf8(), ch.width().unwrap_or(1)));
        valid.chain(chunk.invalid().iter().map(|_| (1, 1)))
    })
}

pub fn cut(text: &BStr, max: usize) -> &BStr {
    let mut width = 0;
    let mut end = 0;
    for (octets, columns) in widths(text) {
        width += columns;
        if width > max {
            break;
        }
        end += octets;
    }
    text[..end].as_bstr()
}

pub fn padded(text: &BStr, width: usize) -> BString {
    let shown: usize = widths(text).map(|(_, columns)| columns).sum();
    let mut out = text.to_owned();
    let padded = out.len() + width.saturating_sub(shown);
    out.resize(padded, b' ');
    out
}

pub fn lossy(text: &[u8]) -> String {
    String::from_utf8_lossy(text).into_owned()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use urf::station::{Callsign, Id, Ssid};

    use super::*;

    fn callsign() -> impl Strategy<Value = Callsign> {
        "[A-Z0-9]{1,6}".prop_map(|text| text.parse().unwrap())
    }

    fn id() -> impl Strategy<Value = Id> {
        (callsign(), 0u8..=15).prop_map(|(call, ssid)| Id::new(call, Ssid::try_from(ssid).unwrap()))
    }

    #[test]
    fn each_control_character_in_a_line_is_a_space() {
        assert_eq!(one_line("x\r/EX\rK 1"), "x /EX K 1");
        assert_eq!(one_line("Hi\r\nthere"), "Hi  there");
        assert_eq!(one_line("a\tb\0c\u{1b}\u{7f}"), "a b c  ");
    }

    #[test]
    fn a_line_is_otherwise_the_octets_it_was_made_of() {
        assert_eq!(one_line("  Grüße, 73 "), "  Grüße, 73 ");
        assert_eq!(one_line(b"Tr\xE8s bien"), b"Tr\xE8s bien");
        assert_eq!(one_line(b"\x80\x85\x9b\xa0\xff"), b"\x80\x85\x9b\xa0\xff");
        assert_eq!(one_line(""), "");
    }

    #[test]
    fn a_word_is_trimmed_and_has_no_white_space_or_control_character_in_it() {
        assert_eq!(word(b" K1ABC\r\n"), Some(&b"K1ABC"[..]));
        assert_eq!(word(b"M\xDCLLER"), Some(&b"M\xDCLLER"[..]));
        assert_eq!(word(b"\x85\xa0"), Some(&b"\x85\xa0"[..]));
        for text in [&b""[..], b"  ", b"K1 ABC", b"K1\tABC", b"K1\0ABC", b"K1\x7fABC"] {
            assert_eq!(word(text), None, "{text:?}");
        }
    }

    #[test]
    fn text_between_two_of_our_own_is_the_octets_it_was() {
        assert_eq!(between("Area ", b"/M\xDCLLER", " made.\n"), b"Area /M\xDCLLER made.\n");
        assert_eq!(between("", "", ""), "");
    }

    #[test]
    fn octets_that_are_not_the_text_of_a_value_are_not_that_value() {
        assert_eq!(parse::<u32>(b"42"), Some(42));
        assert_eq!(parse::<u32>(b"4x"), None);
        assert_eq!(parse::<String>(b"\xE8"), None);
    }

    #[test]
    fn a_column_is_cut_by_what_it_shows_not_by_its_bytes() {
        let cut = |text: &'static str, max| cut(text.into(), max);
        assert_eq!(cut("N7LEM", 10), "N7LEM");
        assert_eq!(cut("abcdefghijkl", 10), "abcdefghij");
        assert_eq!(cut("日本語の件名", 5), "日本");
        assert_eq!(cut("übung", 2), "üb");
    }

    #[test]
    fn an_octet_that_is_not_utf_8_is_one_column_wide_and_is_not_changed() {
        assert_eq!(cut(b"Tr\xE8s bien".into(), 3), b"Tr\xE8".as_bstr());
        assert_eq!(cut(b"\xE9\xE8\xE0 \xFC".into(), 2), b"\xE9\xE8".as_bstr());
        assert_eq!(padded(b"\xE9t\xE9".into(), 5), b"\xE9t\xE9  ".as_bstr());
    }

    #[test]
    fn a_column_is_padded_to_its_width_as_shown_and_never_cut() {
        assert_eq!(padded("WX".into(), 4), "WX  ");
        assert_eq!(padded("日本".into(), 5), "日本 ");
        assert_eq!(padded("N7LEM".into(), 3), "N7LEM");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_line_differs_from_its_text_only_where_that_has_a_control_character(
            text in prop::collection::vec(any::<u8>(), 0..40),
        ) {
            let expected: Vec<u8> = text
                .iter()
                .map(|octet| if matches!(octet, 0..=0x1f | 0x7f) { b' ' } else { *octet })
                .collect();
            prop_assert_eq!(one_line(&text), expected);
        }

        #[test]
        fn a_word_is_the_text_between_the_white_space_around_it(
            before in "[ \t\r\n]{0,3}",
            inside in prop::collection::vec(prop_oneof![0x21u8..0x7f, 0x80u8..], 1..12),
            after in "[ \t\r\n]{0,3}",
        ) {
            let text = [before.as_bytes(), &inside, after.as_bytes()].concat();
            prop_assert_eq!(word(&text), Some(&inside[..]));
        }

        #[test]
        fn text_with_white_space_or_a_control_character_inside_is_no_word(
            before in prop::collection::vec(0x21u8.., 1..6),
            breaks in prop_oneof![0u8..=0x20, Just(0x7f)],
            after in prop::collection::vec(prop_oneof![0x21u8..0x7f, 0x80u8..], 1..6),
        ) {
            let text = [&before[..], &[breaks], &after[..]].concat();
            prop_assert_eq!(word(&text), None);
        }

        #[test]
        fn the_octets_of_a_values_text_are_that_value(
            id in id(),
            call in callsign(),
            number in any::<u32>(),
        ) {
            prop_assert_eq!(parse(id.to_string().as_bytes()), Some(id));
            prop_assert_eq!(parse(call.to_string().as_bytes()), Some(call));
            prop_assert_eq!(parse(number.to_string().as_bytes()), Some(number));
        }

        #[test]
        fn any_octets_are_a_value_or_are_none(
            text in prop::collection::vec(any::<u8>(), 0..12),
        ) {
            let same_text = String::from_utf8(text.clone()).ok();
            prop_assert_eq!(parse::<String>(&text), same_text.clone());
            prop_assert_eq!(parse::<Id>(&text), same_text.and_then(|text| text.parse().ok()));
        }

        #[test]
        fn what_is_cut_begins_the_text_and_is_no_wider_than_its_column(
            text in prop::collection::vec(any::<u8>(), 0..40),
            max in 0usize..20,
        ) {
            let text = text.as_bstr();
            let kept = cut(text, max);
            prop_assert!(text.starts_with(kept));
            prop_assert!(widths(kept).map(|(_, columns)| columns).sum::<usize>() <= max);
            prop_assert_eq!(&padded(text, max)[..text.len()], &text[..]);
        }
    }
}
