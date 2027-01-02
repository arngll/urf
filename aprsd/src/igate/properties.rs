// SPDX-License-Identifier: ISC

use super::*;
use bstr::{BString, ByteSlice};
use proptest::prelude::*;

use crate::{strategy, types::ObjectName};

fn message_text() -> impl Strategy<Value = MessageText> {
    let octet =
        any::<u8>().prop_filter("a printable octet", |b| *b != b'{' && !b.is_ascii_control());
    let octets = prop::collection::vec(octet, 0..=MessageText::LONGEST).prop_map(BString::from);
    let character =
        any::<char>().prop_filter("a printable character", |c| *c != '{' && !c.is_control());
    let characters = prop::collection::vec(character, 0..=MessageText::LONGEST)
        .prop_map(|characters| BString::from(characters.into_iter().collect::<String>()));
    prop_oneof![octets, characters]
        .prop_filter_map("text that a message can carry", |text| MessageText::try_from(text).ok())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn a_queued_message_comes_back(
        id in any::<urf::station::Id>(), text in message_text(),
    ) {
        let addressee = id.to_string();
        let mut gate = Igate::new(AprsConfig {
            ports: vec!["vhf".parse().unwrap()], ..AprsConfig::default()
        });
        let number = gate.queue_message(&addressee, text.clone(), 1000).unwrap();
        let info = gate.tick(1000).into_iter().find_map(|action| match action {
            Action::TransmitRf { info, .. } => Some(info),
            _ => None,
        }).unwrap();
        let Payload::Message(read) = parse::parse_aprs_payload(b"APRS", &info).unwrap() else {
            panic!("expected a numbered message")
        };
        prop_assert_eq!((read.addressee, read.identifier), (addressee, Some(number)));
        prop_assert_eq!(read.text.as_bytes(), text.as_bytes());
    }

    #[test]
    fn an_object_report_comes_back(
        name in strategy::object_name(), position in strategy::position(), symbol in strategy::symbol(),
        comment in "(?s:.*)", live in any::<bool>(), now in any::<u64>(),
    ) {
        let state = if live { ObjState::Live } else { ObjState::Killed };
        let object = AprsObject {
            name: ObjectName::parse(&name).unwrap(), position, symbol, comment, interval: std::time::Duration::ZERO,
        };
        let wire = object_report(&object, state, now);
        let Payload::Object(read) = parse::parse_aprs_payload(b"APRS", wire.as_bytes()).unwrap() else {
            panic!("expected an object report")
        };
        prop_assert_eq!(read.name, object.name);
        prop_assert_eq!(read.state, state);
        prop_assert_eq!(read.symbol, symbol);
        prop_assert_eq!(read.comment, object.comment);
        prop_assert_eq!(read.pos.ambiguity, position.ambiguity);
        prop_assert!((read.pos.lat - position.lat).abs() <= 0.5 / 6000.0 + 1e-12);
        prop_assert!((read.pos.lon - position.lon).abs() <= 0.5 / 6000.0 + 1e-12);
    }
}
