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
    fn any_text_is_a_destination_or_is_refused(text in any::<String>()) {
        if let Ok(Destination::Station { to, at }) = Destination::parse(&text) {
            prop_assert_eq!(Recipient::new(&to), Some(to));
            prop_assert!(at.is_none_or(|at| !at.as_str().is_empty()));
        }
    }

    #[test]
    fn an_originator_reads_back_as_it_is_written(
        text in any::<String>(),
        address in "[a-z0-9]{1,8}@[a-z0-9]{1,8}\\.[a-z]{2,3}",
    ) {
        if let Ok(from) = Originator::parse(&text) {
            prop_assert_eq!(Originator::parse(&from.to_string()), Ok(from));
        }
        let email = Originator::Email(address.parse().unwrap());
        prop_assert_eq!(Originator::parse(&format!("SMTP:{address}")), Ok(email.clone()));
        prop_assert_eq!(Originator::parse(&email.to_string()), Ok(email));
    }

    #[test]
    fn any_text_is_an_addressee_and_a_sender_or_is_refused(text in r"[\x00-\x20a-zé\x7f-\xa0]{0,12}") {
        let trimmed = text.trim();
        let word = !trimmed.is_empty()
            && !trimmed.contains(|c: char| c.is_whitespace() || c.is_control());
        let expected = word.then(|| trimmed.to_ascii_uppercase());
        prop_assert_eq!(Recipient::new(&text).map(|to| to.to_string()), expected.clone());
        prop_assert_eq!(Sender::new(&text).map(|from| from.to_string()), expected);
    }

    #[test]
    fn any_stored_text_reads_as_an_addressee_and_a_sender(text in r"[\x00-\x20a-zé\x7f-\xa0]{0,12}") {
        let to = Recipient::from_stored(&text);
        prop_assert_eq!(Recipient::new(&to), Some(to));
        let from = Sender::from_stored(&text);
        prop_assert_eq!(Sender::new(&from), Some(from));
    }

    #[test]
    fn any_text_of_a_message_is_a_bbs_or_is_refused(text in any::<String>()) {
        let trimmed = text.trim();
        let a_bbs = !trimmed.is_empty() && !trimmed.contains(char::is_whitespace);
        match At::from_wire("at", &text) {
            Ok(at) => {
                prop_assert!(a_bbs);
                prop_assert_eq!(at.as_str(), trimmed.to_ascii_uppercase());
                prop_assert_eq!(At::from_wire("at", at.as_str()).ok(), Some(at));
            }
            Err(_) => prop_assert!(!a_bbs),
        }
    }

    #[test]
    fn a_destination_typed_as_to_at_reads_back(
        to in "[^@\\s\\pC]+",
        at in proptest::option::of("[^\\s]+"),
        address in "[a-z0-9]{1,8}@[a-z0-9]{1,8}\\.[a-z]{2,3}",
    ) {
        let typed = match &at {
            Some(at) => format!("{to}@{at}"),
            None => to.clone(),
        };
        prop_assert_eq!(
            Destination::parse(&typed),
            Ok(Destination::Station {
                to: Recipient::new(&to).unwrap(),
                at: at.as_deref().and_then(At::new),
            })
        );
        prop_assert_eq!(
            Destination::parse(&format!("SMTP:{address}")),
            Ok(Destination::Email(address.parse().unwrap()))
        );
    }
}
