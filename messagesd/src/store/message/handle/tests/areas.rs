// SPDX-License-Identifier: ISC

use super::*;
use message::Selection;
use message::Type::{Bulletin, Personal};
use message::sequence::Name;
use messagesd_client::message::{Scope, SequenceMark};
use urf::types::message::testing::{NOW, new_message, selected};
use urf::types::station::testing::who;

fn send(store: &Handle, msg_type: message::Type, to: &str) -> String {
    let id = store.create_message(new_message(msg_type, "W1AW", to, "Test", NOW), "text").unwrap();
    name(store, id)
}

fn email_from(store: &Handle, from: &str) -> String {
    let new = message::New {
        dst: message::Destination::Email("john@example.com".parse().unwrap()),
        ..new_message(Personal, from, "", "Test", NOW)
    };
    let id = store.create_message(new, "text").unwrap();
    name(store, id)
}

fn name(store: &Handle, id: message::Id) -> String {
    store.get_header(id).unwrap().unwrap().name().to_string()
}

fn purge(store: &Handle) -> Vec<message::Id> {
    store.run_housekeeping(SignedDuration::from_hours(24), NOW).unwrap().0
}

fn scope(call: &str) -> Scope {
    Scope { operator: who(call), sysop: false, now: NOW, killed: false }
}

fn picked(store: &Handle, which: &Selection, scope: &Scope) -> Vec<String> {
    store.select(which, scope).unwrap().iter().map(|h| h.name().to_string()).collect()
}

#[test]
fn each_area_numbers_its_own_messages_from_one_whatever_order_they_come_in() {
    let store = test_store();
    let mut given = Vec::new();
    for n in 1..=10 {
        given.push(send(&store, Bulletin, "AX25"));
        if n % 2 == 0 {
            given.push(send(&store, Bulletin, "FORSALE"));
        }
    }
    assert_eq!(
        given,
        [
            "AX25/1",
            "AX25/2",
            "FORSALE/1",
            "AX25/3",
            "AX25/4",
            "FORSALE/2",
            "AX25/5",
            "AX25/6",
            "FORSALE/3",
            "AX25/7",
            "AX25/8",
            "FORSALE/4",
            "AX25/9",
            "AX25/10",
            "FORSALE/5"
        ]
    );
}

#[test]
fn every_kind_of_message_to_one_name_shares_its_numbers() {
    let store = test_store();
    assert_eq!(send(&store, Personal, "N7LEM"), "N7LEM/1");
    assert_eq!(send(&store, message::Type::Traffic, "n7lem"), "N7LEM/2");
    assert_eq!(send(&store, Bulletin, "N7LEM"), "N7LEM/3");
}

#[test]
fn a_number_is_not_given_again_when_its_message_is_removed_for_good() {
    let store = test_store();
    for _ in 0..10 {
        send(&store, Bulletin, "WX");
    }
    for id in [2, 5, 9, 10] {
        store.kill_message(message::Id(id)).unwrap();
    }
    assert_eq!(purge(&store), [2, 5, 9, 10].map(message::Id));
    assert_eq!(store.categories(None).unwrap()[0].count, 6);
    assert_eq!(send(&store, Bulletin, "WX"), "WX/11");
}

#[test]
fn an_area_that_was_emptied_goes_on_from_where_it_was() {
    let store = test_store();
    for id in 1..=3 {
        send(&store, Bulletin, "WX");
        store.kill_message(message::Id(id)).unwrap();
    }
    assert_eq!(purge(&store), [1, 2, 3].map(message::Id));
    assert_eq!(store.categories(None).unwrap(), []);
    assert_eq!(send(&store, Bulletin, "WX"), "WX/4");
}

#[test]
fn a_store_opened_again_goes_on_with_each_areas_numbers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("messages.db");
    let open = || Handle::open(&path, &urf::types::station::testing::id("N7LEM")).unwrap();
    let store = open();
    send(&store, Bulletin, "WX");
    send(&store, Bulletin, "WX");
    send(&store, Bulletin, "DX");
    store.kill_message(message::Id(2)).unwrap();
    purge(&store);
    drop(store);

    let store = open();
    assert_eq!(send(&store, Bulletin, "WX"), "WX/3");
    assert_eq!(send(&store, Bulletin, "DX"), "DX/2");
}

#[test]
fn a_message_that_is_refused_takes_no_number() {
    let store = test_store();
    let bid = message::Bid::new("1_W1AW");
    let new = message::New { bid, ..new_message(Bulletin, "W1AW", "WX", "Test", NOW) };
    store.create_message(new.clone(), "text").unwrap();
    assert!(store.create_message(new, "text").is_err());
    assert_eq!(send(&store, Bulletin, "WX"), "WX/2");
}

#[test]
fn a_message_to_the_internet_is_in_its_senders_sent_area() {
    let store = test_store();
    assert_eq!(email_from(&store, "N7LEM"), "N7LEM.SENT/1");
    assert_eq!(email_from(&store, "KZ2X"), "KZ2X.SENT/1");
    assert_eq!(email_from(&store, "N7LEM"), "N7LEM.SENT/2");
    let n7lem = scope("N7LEM");
    let sent = Selection::Area("N7LEM.SENT".into());
    assert_eq!(picked(&store, &sent, &n7lem), ["N7LEM.SENT/1", "N7LEM.SENT/2"]);
    assert_eq!(picked(&store, &sent, &scope("KZ2X")), [] as [String; 0]);

    store.mark_sequence(&Name::seen(), &sent, SequenceMark::Add, &n7lem).unwrap();
    let kept: Vec<(String, usize)> = store
        .sequences(&who("N7LEM"))
        .unwrap()
        .into_iter()
        .map(|s| (s.area.to_string(), s.members))
        .collect();
    assert_eq!(kept, [("N7LEM.SENT".to_owned(), 2)]);
}

#[test]
fn a_selection_by_numbers_is_of_its_area_and_of_what_the_user_may_read() {
    let store = test_store();
    for to in ["WX", "N7LEM", "WX", "VK2DOT", "WX", "WX", "DX"] {
        let kind = if to.len() == 2 { Bulletin } else { Personal };
        send(&store, kind, to);
    }
    let n7lem = scope("N7LEM");
    let numbered = |text: &str| picked(&store, &selected(text), &n7lem);
    assert_eq!(numbered("WX/3"), ["WX/3"]);
    assert_eq!(numbered("wx/2-3"), ["WX/2", "WX/3"]);
    assert_eq!(numbered("WX/1,3-4000000000"), ["WX/1", "WX/3", "WX/4"]);
    assert_eq!(numbered("WX/2 DX/1 N7LEM/1"), ["N7LEM/1", "WX/2", "DX/1"]);
    assert_eq!(numbered("WX/5"), [] as [String; 0]);
    assert_eq!(numbered("VK2DOT/1"), [] as [String; 0]);
    let sysop = Scope { sysop: true, ..n7lem.clone() };
    assert_eq!(picked(&store, &selected("VK2DOT/1"), &sysop), ["VK2DOT/1"]);
    assert_eq!(
        picked(&store, &Selection::Area("WX".into()), &n7lem),
        ["WX/1", "WX/2", "WX/3", "WX/4"]
    );
    assert_eq!(picked(&store, &Selection::Area("VK2DOT".into()), &n7lem), [] as [String; 0]);
}

#[test]
fn a_name_finds_its_message_killed_or_not_and_no_other() {
    let store = test_store();
    send(&store, Bulletin, "WX");
    send(&store, Personal, "N7LEM");
    send(&store, Bulletin, "WX");
    store.kill_message(message::Id(3)).unwrap();
    let found = |area: &str, number: u32| {
        let number = message::Number::new(number).unwrap();
        let name = message::Name { area: area.into(), number };
        store.get_named(&name).unwrap().map(|header| header.id)
    };
    assert_eq!(found("WX", 1), Some(message::Id(1)));
    assert_eq!(found("wx", 2), Some(message::Id(3)));
    assert_eq!(found("N7LEM", 1), Some(message::Id(2)));
    assert_eq!(found("WX", 3), None);
    assert_eq!(found("DX", 1), None);
}
