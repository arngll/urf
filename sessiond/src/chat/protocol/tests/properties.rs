// SPDX-License-Identifier: MIT

use super::*;
use proptest::prelude::*;

#[test]
#[ignore]
fn handshake_prefix_preserves_suffix() {
    assert_eq!(LinkMessage::parse(b"OK connected"), Some(LinkMessage::from("OK connected")));
    assert_eq!(LinkMessage::parse(b"*RTL extra"), Some(LinkMessage::from("*RTL extra")));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    #[ignore]
    fn handshake_round_trip(text in "[^\u{1}\r]{1,128}") {
        let original = LinkMessage::Handshake(text);
        let encoded = original.encode();
        let line = encoded.strip_suffix(b"\r").unwrap();
        prop_assert_eq!(LinkMessage::parse(line), Some(original));
    }

    #[test]
    #[ignore]
    fn handshake_prefix_round_trip(prefix in prop::sample::select(vec!["OK", "*RTL"]), suffix in "[^\r]{1,128}") {
        let original = LinkMessage::Handshake(format!("{prefix}{suffix}"));
        let encoded = original.encode();
        let line = encoded.strip_suffix(b"\r").unwrap();
        prop_assert_eq!(LinkMessage::parse(line), Some(original));
    }

    #[test]
    #[ignore]
    fn link_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = LinkMessage::parse(&input);
    }
}
