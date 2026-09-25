// SPDX-License-Identifier: MIT

use super::*;
use proptest::prelude::*;

fn message() -> impl Strategy<Value = Em> {
    (
        prop::option::of("[A-Z0-9_]{1,12}"),
        0i64..30_000_000,
        prop::sample::select(vec![
            message::Type::Personal,
            message::Type::Bulletin,
            message::Type::Traffic,
        ]),
        "[A-Z0-9]{1,6}",
        "[A-Z0-9]{1,6}",
        "[A-Za-z0-9]{0,60}",
        "[A-Z0-9]{0,6}",
        prop::collection::vec(any::<u8>(), 0..1024),
        prop::collection::vec(
            ("[a-z0-9.]{1,20}", prop::collection::vec(any::<u8>(), 0..512)),
            0..5,
        ),
    )
        .prop_map(|(mid, minute, msg_type, from, to, subject, mbo, body, files)| Em {
            mid: mid.and_then(|value| message::Bid::new(&value)),
            date: Timestamp::from_second(minute * 60).unwrap(),
            msg_type,
            from: from.as_str().into(),
            to: to.as_str().into(),
            subject,
            mbo,
            body,
            files: files.into_iter().map(|(name, data)| File { name, data }).collect(),
        })
}

#[test]
#[ignore]
fn binary_payloads_are_not_header_text() {
    let mut value = em("BINARY", message::Type::Personal, &[0xff, 0]);
    value.files = vec![file("bytes.bin", &[0xfe, 0x80])];
    assert_eq!(Em::parse(&value.encode()), Ok(value));
}

#[test]
#[ignore]
fn missing_body_bytes_are_rejected() {
    let value = em("SHORT", message::Type::Personal, b"abc");
    let mut bytes = value.encode();
    bytes.pop();
    assert_eq!(
        Em::parse(&bytes).map_err(|error| error.to_string()),
        Err("truncated B2 payload".into())
    );
}

#[test]
#[ignore]
fn missing_attachment_bytes_are_rejected() {
    let mut value = em("SHORT", message::Type::Personal, b"body");
    value.files = vec![file("data.txt", b"abc")];
    let mut bytes = value.encode();
    bytes.pop();
    assert_eq!(
        Em::parse(&bytes).map_err(|error| error.to_string()),
        Err("truncated B2 payload".into())
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    #[ignore]
    fn container_round_trip(value in message()) {
        prop_assert_eq!(Em::parse(&value.encode()), Ok(value));
    }

    #[test]
    #[ignore]
    fn arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = Em::parse(&input);
    }
}
