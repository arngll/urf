// SPDX-License-Identifier: ISC

use std::borrow::Cow;

use encodify::hex::PERCENT;
use urf_mail::message::Area;

pub fn encode(octets: &[u8], is_literal: impl Fn(u8) -> bool) -> String {
    let mut text = String::new();
    for &octet in octets {
        if octet.is_ascii() && octet != b'%' && is_literal(octet) {
            text.push(char::from(octet));
        } else {
            text.push_str(&format!("%{octet:02X}"));
        }
    }
    text
}

pub fn decode(text: &[u8]) -> Option<Vec<u8>> {
    PERCENT.decode(text).ok().map(Cow::into_owned)
}

pub fn area<'a>(levels: impl IntoIterator<Item = &'a [u8]>) -> Option<Area> {
    let mut path = Vec::new();
    for level in levels {
        let level = decode(level).filter(|level| !level.contains(&b'/'))?;
        path.push(b'/');
        path.extend(level);
    }
    Area::parse(path).ok()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn an_octet_outside_the_alphabet_is_a_percent_sign_and_two_hex_digits() {
        assert_eq!(encode(b"M\xDCLLER", |octet| octet.is_ascii_alphanumeric()), "M%DCLLER");
        assert_eq!(encode(b"WX.NE", |octet| octet != b'.'), "WX%2ENE");
        assert_eq!(encode("Übung".as_bytes(), |_| true), "%C3%9Cbung");
        assert_eq!(encode(b"100%", |_| true), "100%25");
        assert_eq!(encode(b"", |_| true), "");
    }

    #[test]
    fn hex_digits_are_read_in_either_case_and_text_without_two_after_the_sign_is_refused() {
        let decoded = |text: &str| decode(text.as_bytes());
        assert_eq!(decoded("M%DCLLER"), Some(b"M\xDCLLER".to_vec()));
        assert_eq!(decoded("M%dcLLER"), Some(b"M\xDCLLER".to_vec()));
        assert_eq!(decoded("WX"), Some(b"WX".to_vec()));
        for text in ["100%", "%4", "%zz", "% 41", "a%+4b"] {
            assert_eq!(decoded(text), None, "{text}");
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn any_octets_are_written_in_ascii_and_read_back_whatever_the_alphabet(
            octets in prop::collection::vec(any::<u8>(), 0..40),
            alphabet in prop::collection::hash_set(any::<u8>(), 0..256),
        ) {
            let written = encode(&octets, |octet| alphabet.contains(&octet));
            prop_assert!(written.is_ascii());
            prop_assert_eq!(decode(written.as_bytes()), Some(octets));
        }

        #[test]
        fn any_text_is_read_or_refused(text in prop::collection::vec(any::<u8>(), 0..40)) {
            let _ = decode(&text);
        }
    }
}
