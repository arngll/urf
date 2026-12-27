// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

fn word(longest: usize) -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(prop_oneof![0x21u8..0x40, 0x41u8..0x7f, 0x80u8..], 1..=longest)
}

fn text(longest: usize) -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(prop_oneof![0x20u8..0x7f, 0x80u8..], 0..=longest)
        .prop_map(|text| text.trim_ascii().to_vec())
}

fn each_once(written: &[(Vec<u8>, Vec<u8>)]) -> Vec<message::Destination> {
    let mut recipients = Vec::new();
    for dst in written.iter().map(|(to, at)| station(to, at)) {
        if !recipients.contains(&dst) {
            recipients.push(dst);
        }
    }
    recipients
}

fn message() -> impl Strategy<Value = Em> {
    (
        prop::option::of(word(message::Bid::MAX_LEN)),
        0i64..30_000_000,
        prop::sample::select(vec![
            message::Type::Personal,
            message::Type::Bulletin,
            message::Type::Traffic,
        ]),
        word(6),
        prop::collection::vec((word(4), prop_oneof![Just(Vec::new()), word(16)]), 1..4)
            .prop_map(|written| each_once(&written)),
        text(60),
        text(6),
        prop::collection::vec(any::<u8>(), 0..1024),
        prop::collection::vec(
            (
                text(20).prop_filter("a file has a name", |name| !name.is_empty()),
                prop::collection::vec(any::<u8>(), 0..512),
            ),
            0..5,
        ),
    )
        .prop_map(|(mid, minute, msg_type, from, to, subject, mbo, body, files)| Em {
            mid: mid.and_then(|value| message::Bid::new(&value)),
            date: Timestamp::from_second(minute * 60).unwrap(),
            msg_type,
            from: originator(&from),
            to,
            subject: subject.into(),
            mbo: mbo.into(),
            body,
            files: files.into_iter().map(|(name, data)| File { name: name.into(), data }).collect(),
        })
}

#[test]
fn binary_payloads_are_not_header_text() {
    let mut value = em("BINARY", message::Type::Personal, &[0xff, 0]);
    value.files = vec![file("bytes.bin", &[0xfe, 0x80])];
    assert_eq!(Em::parse(&value.encode()), Ok(value));
}

#[test]
fn short_body_keeps_received_bytes() {
    let mut value = em("SHORT", message::Type::Personal, b"abc");
    let mut bytes = value.encode();
    bytes.pop();
    value.body = b"ab".to_vec();
    assert_eq!(Em::parse(&bytes), Ok(value));
}

#[test]
fn short_attachment_keeps_received_bytes() {
    let mut value = em("SHORT", message::Type::Personal, b"body");
    value.files = vec![file("data.txt", b"abc")];
    let mut bytes = value.encode();
    bytes.pop();
    value.files = vec![file("data.txt", b"ab")];
    assert_eq!(Em::parse(&bytes), Ok(value));
}

#[test]
fn winlink_body_count_can_exceed_received_data_by_two() {
    let value = em("WINLINK", message::Type::Personal, b"Hello\r\n");
    let encoded = String::from_utf8(value.encode()).unwrap();
    let encoded = encoded.replace("Body: 7\r\n", "Body: 9\r\n");
    assert_eq!(Em::parse(encoded.as_bytes()), Ok(value));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn container_round_trip(value in message()) {
        prop_assert_eq!(Em::parse(&value.encode()), Ok(value));
    }

    #[test]
    fn arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = Em::parse(&input);
    }
}
