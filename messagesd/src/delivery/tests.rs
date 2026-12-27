// SPDX-License-Identifier: ISC

use bytes::Bytes;

use super::*;
use crate::store::Stores;
use crate::sysop;

fn store() -> Handle {
    crate::test_util::stores().messages
}

fn rules() -> Rules {
    Rules::of(&MailConfig::default(), &station::testing::id("N7LEM"))
}

fn note(body: &'static [u8]) -> Delivery {
    Delivery {
        msg_type: message::Type::Personal,
        from: urf_mail::message::testing::originator("N7LEM"),
        dst: urf_mail::message::testing::station("VK2DOT", ""),
        bid: message::Bid::new("12_N7LEM"),
        subject: "Offer".into(),
        body: Bytes::from_static(body),
        attachments: Vec::new(),
    }
}

const NOW: jiff::Timestamp = jiff::Timestamp::constant(1_700_000_000, 0);

#[test]
fn a_message_the_filters_refuse_is_not_stored() {
    let store = store();
    let filters = MailFilterConfig {
        reject: urf_config::MailPatterns { to: vec!["VK2DOT".into()], ..Default::default() },
        ..Default::default()
    };
    let rules = Rules { filters, sysop: sysop::Address::Mailbox };
    assert!(matches!(
        rules.accept(&store, Caller::OverTheAir, &note(b"hi"), None, NOW),
        Err(Rejection::Filtered)
    ));
    assert_eq!(store.get_header(message::Id(1)).unwrap(), None);
}

#[test]
fn a_message_is_stored_as_the_bytes_that_arrived() {
    let store = store();
    let rules = Rules { filters: MailFilterConfig::default(), sysop: sysop::Address::Mailbox };
    assert_eq!(
        rules.accept(&store, Caller::OverTheAir, &note(b"caf\xe9"), None, NOW).unwrap(),
        Accepted::Stored(message::Id(1))
    );
    assert_eq!(Vec::<u8>::from(store.read_body(message::Id(1)).unwrap()), b"caf\xe9");
    assert_eq!(store.get_header(message::Id(1)).unwrap().unwrap().body_length, 4);
}

#[test]
fn a_message_from_an_email_address_is_not_refused_for_its_senders_callsign() {
    let store = store();
    let rules = Rules { filters: MailFilterConfig::default(), sysop: sysop::Address::Mailbox };
    let from = urf_mail::message::testing::originator("SMTP:John.Doe@Example.com");
    assert_eq!(
        rules
            .accept(&store, Caller::OverTheAir, &Delivery { from, ..note(b"hi") }, None, NOW)
            .unwrap(),
        Accepted::Stored(message::Id(1))
    );
}

#[test]
fn a_bad_word_is_found_in_a_body_that_is_not_utf_8() {
    let store = store();
    let filters = MailFilterConfig { bad_words: vec!["spam".into()], ..Default::default() };
    let rules = Rules { filters, sysop: sysop::Address::Mailbox };
    assert_eq!(
        rules.accept(&store, Caller::OverTheAir, &note(b"caf\xe9 spam"), None, NOW).unwrap(),
        Accepted::Held(message::Id(1))
    );
    assert_eq!(Vec::<u8>::from(store.read_body(message::Id(1)).unwrap()), b"caf\xe9 spam");
}

#[test]
fn a_hold_the_filters_or_the_caller_name_holds_it_and_tells_the_sysop_why() {
    let words = MailFilterConfig { bad_words: vec!["spam".into()], ..Default::default() };
    for (filters, also, body, why) in [
        (words, Some(sysop::Hold::Looping), &b"spam"[..], "a hold filter matched"),
        (MailFilterConfig::default(), Some(sysop::Hold::Looping), &b"hi"[..], "it may be looping"),
    ] {
        let store = store();
        let rules = Rules { filters, sysop: sysop::Address::Mailbox };
        let body = Bytes::copy_from_slice(body);
        let held = rules
            .accept(&store, Caller::OverTheAir, &Delivery { body, ..note(b"") }, also, NOW)
            .unwrap();
        assert_eq!(held, Accepted::Held(message::Id(1)));
        assert!(store.get_header(message::Id(1)).unwrap().unwrap().held());
        assert_eq!(
            store.read_body(message::Id(2)).unwrap(),
            format!("Held message /VK2DOT/1: {why}\nFrom N7LEM to VK2DOT: Offer\n")
        );
    }
}

#[test]
fn a_held_message_is_answered_as_held_when_the_notice_to_the_sysop_cannot_be_stored() {
    let dir = tempfile::tempdir().unwrap();
    let store = Stores::open(dir.path(), &station::testing::id("N7LEM")).unwrap().messages;
    crate::test_util::make_places_unreadable(dir.path());

    let held =
        rules().accept(&store, Caller::OverTheAir, &note(b"hi"), Some(Hold::Looping), NOW).unwrap();

    assert_eq!(held, Accepted::Held(message::Id(1)));
    assert!(store.get_header(message::Id(1)).unwrap().unwrap().held());
    assert_eq!(store.message_count().unwrap(), 1);
}

#[test]
fn a_message_from_a_name_with_a_slash_is_refused_and_not_stored_even_if_a_filter_would_hold_it() {
    let store = store();
    let filters = MailFilterConfig { bad_words: vec!["spam".into()], ..Default::default() };
    let rules = Rules { filters, sysop: sysop::Address::Mailbox };
    let to_ann = Delivery {
        from: urf_mail::message::testing::originator("W1AW/4"),
        dst: message::Destination::Email("ann@example.org".parse().unwrap()),
        ..note(b"spam")
    };
    let refused = rules.accept(&store, Caller::OverTheAir, &to_ann, None, NOW);
    assert!(matches!(refused, Err(Rejection::Filtered)), "{refused:?}");
    assert_eq!(store.message_count().unwrap(), 0);
}

#[test]
fn a_message_addressed_to_what_names_no_addressees_area_is_refused() {
    let rules = rules();
    for (msg_type, to) in [
        (message::Type::Bulletin, "SENT"),
        (message::Type::Bulletin, "sent"),
        (message::Type::Bulletin, "N7LEM/SENT"),
        (message::Type::Bulletin, "/WX"),
        (message::Type::Personal, "SENT"),
        (message::Type::Personal, "KZ2X/3"),
    ] {
        let store = store();
        let dst = urf_mail::message::testing::station(to, "");
        let addressed = Delivery { msg_type, dst, ..note(b"hi") };
        let refused = rules.accept(&store, Caller::OverTheAir, &addressed, None, NOW);
        assert!(matches!(refused, Err(Rejection::Filtered)), "{to}: {refused:?}");
        assert_eq!(store.get_header(message::Id(1)).unwrap(), None);
    }
}

#[test]
fn the_rules_refuse_a_message_for_its_names_as_they_do_for_a_filter() {
    let n7lem = urf_mail::message::testing::originator("N7LEM");
    let message = filters::Message {
        kind: message::Type::Personal,
        from: &n7lem,
        to: "VK2DOT".into(),
        at: "".into(),
        bid: None,
        subject: "Offer".into(),
        body: "cheap spam here".into(),
        length: 15,
    };
    let to = |call: &str| urf_mail::message::testing::station(call, "");
    let filters = MailFilterConfig { bad_words: vec!["spam".into()], ..Default::default() };
    let holding = Rules { filters, sysop: sysop::Address::Mailbox };

    assert_eq!(rules().what_to_do(&message, &to("VK2DOT")), FilterResult::Accept);
    assert_eq!(holding.what_to_do(&message, &to("VK2DOT")), FilterResult::Hold);
    let to_sent = filters::Message { to: "SENT".into(), ..message };
    assert_eq!(rules().what_to_do(&to_sent, &to("SENT")), FilterResult::Reject);
    assert_eq!(holding.what_to_do(&to_sent, &to("SENT")), FilterResult::Reject);
}
