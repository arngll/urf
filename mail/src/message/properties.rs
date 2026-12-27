// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::*;

fn kind() -> impl Strategy<Value = Type> {
    prop_oneof![Just(Type::Personal), Just(Type::Bulletin), Just(Type::Traffic)]
}

fn status() -> impl Strategy<Value = Status> {
    prop_oneof![
        Just(Status::New),
        Just(Status::Read),
        Just(Status::Forwarded),
        Just(Status::Killed),
        Just(Status::Held),
        Just(Status::Done),
    ]
}

fn octets() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        proptest::collection::vec(any::<u8>(), 0..12),
        proptest::collection::vec(prop_oneof![0x1fu8..0x41, 0x61u8..0x64, 0x7eu8..0xa1], 0..12),
    ]
}

fn as_a_word(text: &[u8]) -> Option<Vec<u8>> {
    let trimmed = text.trim_ascii();
    let breaks = |octet: &u8| matches!(octet, 0..=0x20 | 0x7f);
    let word = !trimmed.is_empty() && !trimmed.iter().any(breaks);
    word.then(|| trimmed.to_ascii_uppercase())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_type_and_a_status_serialize_back(kind in kind(), status in status()) {
        let json = serde_json::to_string(&kind).unwrap();
        prop_assert_eq!(json.clone(), format!("\"{}\"", kind.as_char()));
        prop_assert_eq!(serde_json::from_str::<Type>(&json).unwrap(), kind);
        let json = serde_json::to_string(&status).unwrap();
        prop_assert_eq!(json.clone(), format!("\"{}\"", status.as_char()));
        prop_assert_eq!(serde_json::from_str::<Status>(&json).unwrap(), status);
    }

    #[test]
    fn any_json_is_a_type_and_a_status_or_is_refused(
        bytes in proptest::collection::vec(any::<u8>(), 0..16),
        c in any::<char>(),
    ) {
        let _ = serde_json::from_slice::<Type>(&bytes);
        let _ = serde_json::from_slice::<Status>(&bytes);
        let json = serde_json::to_string(&c).unwrap();
        prop_assert_eq!(serde_json::from_str::<Type>(&json).ok(), Type::from_char(c));
        prop_assert_eq!(serde_json::from_str::<Status>(&json).ok(), Status::from_char(c));
    }

    #[test]
    fn any_text_is_a_destination_or_is_refused(text in octets()) {
        if let Ok(Destination::Station { to, at }) = Destination::parse(&text) {
            prop_assert_eq!(Recipient::new(to.as_bstr()), Some(to));
            prop_assert!(at.is_none_or(|at| !at.is_empty()));
        }
    }

    #[test]
    fn an_originator_reads_back_as_it_is_written(
        text in octets(),
        address in "[a-z0-9]{1,8}@[a-z0-9]{1,8}\\.[a-z]{2,3}",
    ) {
        if let Ok(from) = Originator::parse(&text) {
            prop_assert_eq!(Originator::parse(from.to_bstring()), Ok(from));
        }
        let email = Originator::Email(address.parse().unwrap());
        prop_assert_eq!(Originator::parse(format!("SMTP:{address}")), Ok(email.clone()));
        prop_assert_eq!(Originator::parse(email.to_bstring()), Ok(email));
    }

    #[test]
    fn any_text_is_an_addressee_and_a_sender_or_is_refused(text in octets()) {
        let expected = as_a_word(&text);
        prop_assert_eq!(Recipient::new(&text).map(|to| to.to_vec()), expected.clone());
        prop_assert_eq!(Sender::new(&text).map(|from| from.to_vec()), expected);
    }

    #[test]
    fn any_text_of_a_message_is_a_bbs_or_is_refused(text in octets()) {
        let read = At::from_wire("at", &text).ok();
        prop_assert_eq!(read.as_ref().map(|at| at.to_vec()), as_a_word(&text));
        if let Some(at) = read {
            prop_assert_eq!(At::from_wire("at", at.as_bstr()), Ok(at));
        }
    }

    #[test]
    fn a_destination_typed_as_to_at_reads_back(
        to in proptest::collection::vec(prop_oneof![0x21u8..0x40, 0x41u8..0x7f, 0x80u8..], 1..12),
        at in proptest::option::of(
            proptest::collection::vec(prop_oneof![0x21u8..0x7f, 0x80u8..], 1..12),
        ),
        address in "[a-z0-9]{1,8}@[a-z0-9]{1,8}\\.[a-z]{2,3}",
    ) {
        let typed = match &at {
            Some(at) => [&to[..], b"@", at].concat(),
            None => to.clone(),
        };
        prop_assume!(!typed.to_ascii_uppercase().starts_with(b"SMTP:"));
        prop_assert_eq!(
            Destination::parse(&typed),
            Ok(Destination::Station {
                to: Recipient::new(&to).unwrap(),
                at: at.and_then(At::new),
            })
        );
        prop_assert_eq!(
            Destination::parse(&format!("SMTP:{address}")),
            Ok(Destination::Email(address.parse().unwrap()))
        );
    }
}
