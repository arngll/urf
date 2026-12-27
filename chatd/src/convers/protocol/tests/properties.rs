// SPDX-License-Identifier: MIT

use super::*;
use proptest::prelude::*;

fn name() -> impl Strategy<Value = Name> {
    word(1..=10).prop_map(|text| Name::parse(text).unwrap())
}

fn word(length: std::ops::RangeInclusive<usize>) -> impl Strategy<Value = BString> {
    let octet = any::<u8>().prop_filter("no white space", |octet| !octet.is_ascii_whitespace());
    prop::collection::vec(octet, length).prop_map(BString::from)
}

fn text() -> impl Strategy<Value = BString> {
    let octet = any::<u8>().prop_filter("no end of line", |octet| !b"\r\n".contains(octet));
    let rest = prop::collection::vec(octet, 0..128);
    let text = (word(1..=1), rest).prop_map(|(first, rest)| [&first[..], &rest].concat().into());
    prop_oneof![Just(BString::default()), text]
}

fn personal() -> impl Strategy<Value = BString> {
    text().prop_filter("an at sign alone stands for no data", |text| text != NO_DATA)
}

fn change() -> impl Strategy<Value = Change> {
    prop_oneof![
        any::<u32>().prop_map(|to| Change::Joined(Channel(to))),
        any::<u32>().prop_map(|from| Change::Left(Channel(from))),
        (any::<u32>(), any::<u32>())
            .prop_map(|(from, to)| Change::Moved { from: Channel(from), to: Channel(to) }),
    ]
}

fn message() -> impl Strategy<Value = Host> {
    prop_oneof![
        (name(), word(0..=16)).prop_map(|(name, revision)| Host::Hello { name, revision }),
        (name(), name(), any::<u64>(), change()).prop_map(|(user, host, timestamp, change)| {
            Host::User { user, host, timestamp, change }
        }),
        (name(), any::<u32>(), text()).prop_map(|(user, channel, text)| Host::Channel {
            user,
            channel: Channel(channel),
            text
        }),
        (name(), name(), text()).prop_map(|(from, to, text)| Host::Personal { from, to, text }),
        (name(), name(), personal()).prop_map(|(user, host, text)| Host::Data { user, host, text }),
        (name(), name(), any::<u32>()).prop_map(|(from, to, channel)| Host::Invite {
            from,
            to,
            channel: Channel(channel)
        }),
        (name(), name(), name()).prop_map(|(host, looped, via)| Host::Loop { host, looped, via }),
        Just(Host::Ping),
        Just(Host::Pong),
    ]
}

#[test]
fn leading_separators_are_not_text() {
    assert_eq!(
        host(&line("CMSG n7lem 3   hello  there  \r")),
        Some(Host::Channel {
            user: called("n7lem"),
            channel: Channel(3),
            text: "hello  there  ".into()
        })
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn host_round_trip(original in message()) {
        let encoded = original.encode();
        let decoded = host(&encoded);
        prop_assert_eq!(decoded.as_ref().map(Host::encode), Some(encoded));
        prop_assert_eq!(decoded, Some(original));
    }

    #[test]
    fn host_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = host(&input);
    }

    #[test]
    fn marked_host_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let mut bytes = b"/".to_vec();
        bytes.extend_from_slice(&MARK);
        bytes.extend(input);
        let _ = host(&bytes);
    }
}
