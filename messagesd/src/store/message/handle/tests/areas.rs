// SPDX-License-Identifier: ISC

use super::*;
use message::Selection;
use message::Type::{Bulletin, Personal};
use message::sequence::Name;
use messagesd_client::message::{Requester, Scope, SequenceMark};
use urf::station::testing::who;
use urf_mail::message::testing::{NOW, area, name, new_message, selected, sender};

fn send_from(store: &Handle, msg_type: message::Type, from: &str, to: &str) -> Vec<String> {
    let id = store.create_message(new_message(msg_type, from, to, "Test", NOW), "text").unwrap();
    names(store, id)
}

fn send(store: &Handle, msg_type: message::Type, to: &str) -> String {
    send_from(store, msg_type, "W1AW", to).remove(0)
}

fn email_from(store: &Handle, from: &str) -> Vec<String> {
    let new = message::New {
        dst: message::Destination::Email("john@example.com".parse().unwrap()),
        ..new_message(Personal, from, "K1ABC", "Test", NOW)
    };
    let id = store.create_message(new, "text").unwrap();
    names(store, id)
}

fn names(store: &Handle, id: message::Id) -> Vec<String> {
    store.places(id).unwrap().iter().map(ToString::to_string).collect()
}

fn purge(store: &Handle) -> Vec<message::Id> {
    store.run_housekeeping(SignedDuration::from_hours(24), NOW).unwrap().0
}

fn scope(call: &str) -> Scope {
    Scope { requester: Requester::User(who(call)), killed: false }
}

fn picked(store: &Handle, which: &Selection, scope: &Scope) -> Vec<String> {
    store.select(which, scope, NOW).unwrap().iter().map(|entry| entry.name.to_string()).collect()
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
            "/AX25/1",
            "/AX25/2",
            "/FORSALE/1",
            "/AX25/3",
            "/AX25/4",
            "/FORSALE/2",
            "/AX25/5",
            "/AX25/6",
            "/FORSALE/3",
            "/AX25/7",
            "/AX25/8",
            "/FORSALE/4",
            "/AX25/9",
            "/AX25/10",
            "/FORSALE/5"
        ]
    );
}

#[test]
fn every_kind_of_message_to_one_name_shares_its_numbers() {
    let store = test_store();
    assert_eq!(send(&store, Personal, "N7LEM"), "/N7LEM/1");
    assert_eq!(send(&store, message::Type::Traffic, "n7lem"), "/N7LEM/2");
    assert_eq!(send(&store, Bulletin, "N7LEM"), "/N7LEM/3");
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
    assert_eq!(send(&store, Bulletin, "WX"), "/WX/11");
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
    assert_eq!(send(&store, Bulletin, "WX"), "/WX/4");
}

#[test]
fn a_store_opened_again_goes_on_with_each_areas_numbers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("messages.db");
    let open = || Handle::open(&path, &urf::station::testing::id("N7LEM")).unwrap();
    let store = open();
    send(&store, Bulletin, "WX");
    send(&store, Bulletin, "WX");
    send(&store, Bulletin, "DX");
    store.kill_message(message::Id(2)).unwrap();
    purge(&store);
    drop(store);

    let store = open();
    assert_eq!(send(&store, Bulletin, "WX"), "/WX/3");
    assert_eq!(send(&store, Bulletin, "DX"), "/DX/2");
}

#[test]
fn a_message_that_is_refused_takes_no_number() {
    let store = test_store();
    let bid = message::Bid::new("1_W1AW");
    let new = message::New { bid, ..new_message(Bulletin, "W1AW", "WX", "Test", NOW) };
    store.create_message(new.clone(), "text").unwrap();
    assert!(store.create_message(new, "text").is_err());
    assert_eq!(send(&store, Bulletin, "WX"), "/WX/2");
}

#[test]
fn a_message_to_the_internet_is_in_its_senders_sent_area_only() {
    let store = test_store();
    assert_eq!(email_from(&store, "N7LEM"), ["/N7LEM/SENT/1"]);
    assert_eq!(email_from(&store, "KZ2X"), ["/KZ2X/SENT/1"]);
    assert_eq!(email_from(&store, "N7LEM"), ["/N7LEM/SENT/2"]);
    let n7lem = scope("N7LEM");
    let sent = Selection::Area(area("N7LEM/SENT"));
    assert_eq!(picked(&store, &sent, &n7lem), ["/N7LEM/SENT/1", "/N7LEM/SENT/2"]);
    assert_eq!(picked(&store, &sent, &scope("KZ2X")), [] as [String; 0]);

    store.mark_sequence(&Name::seen(), &sent, SequenceMark::Add, &n7lem, NOW).unwrap();
    let kept: Vec<(String, usize)> = store
        .sequences(&who("N7LEM"))
        .unwrap()
        .into_iter()
        .map(|s| (s.area.to_string(), s.members))
        .collect();
    assert_eq!(kept, [("/N7LEM/SENT".to_owned(), 2)]);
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
    assert_eq!(numbered("WX/3"), ["/WX/3"]);
    assert_eq!(numbered("wx/2-3"), ["/WX/2", "/WX/3"]);
    assert_eq!(numbered("WX/1,3-4000000000"), ["/WX/1", "/WX/3", "/WX/4"]);
    assert_eq!(numbered("WX/2 DX/1 N7LEM/1"), ["/N7LEM/1", "/WX/2", "/DX/1"]);
    assert_eq!(numbered("WX/5"), [] as [String; 0]);
    assert_eq!(numbered("VK2DOT/1"), [] as [String; 0]);
    let sysop = Scope { requester: Requester::Sysop(who("N7LEM")), killed: false };
    assert_eq!(picked(&store, &selected("VK2DOT/1"), &sysop), ["/VK2DOT/1"]);
    assert_eq!(
        picked(&store, &Selection::Area(area("WX")), &n7lem),
        ["/WX/1", "/WX/2", "/WX/3", "/WX/4"]
    );
    assert_eq!(picked(&store, &Selection::Area(area("VK2DOT")), &n7lem), [] as [String; 0]);
}

#[test]
fn a_name_finds_its_message_killed_or_not_and_no_other() {
    let store = test_store();
    send(&store, Bulletin, "WX");
    send(&store, Personal, "N7LEM");
    send(&store, Bulletin, "WX");
    store.kill_message(message::Id(3)).unwrap();
    let found = |text: &str| store.get_named(&name(text)).unwrap().map(|header| header.id);
    assert_eq!(found("WX/1"), Some(message::Id(1)));
    assert_eq!(found("wx/2"), Some(message::Id(3)));
    assert_eq!(found("N7LEM/1"), Some(message::Id(2)));
    assert_eq!(found("W1AW/SENT/3"), Some(message::Id(3)));
    assert_eq!(found("WX/3"), None);
    assert_eq!(found("DX/1"), None);
}

#[test]
fn a_message_has_a_number_in_its_addressees_area_and_one_in_its_senders_sent_area() {
    let store = test_store();
    assert_eq!(send_from(&store, Personal, "N7LEM", "K1ABC"), ["/K1ABC/1", "/N7LEM/SENT/1"]);
    assert_eq!(send_from(&store, Personal, "N7LEM", "W1AW"), ["/W1AW/1", "/N7LEM/SENT/2"]);
    assert_eq!(email_from(&store, "N7LEM"), ["/N7LEM/SENT/3"]);
    assert_eq!(send_from(&store, Personal, "KZ2X", "K1ABC"), ["/K1ABC/2", "/KZ2X/SENT/1"]);
}

#[test]
fn a_note_to_oneself_is_in_ones_own_area_and_in_ones_sent_area() {
    let store = test_store();
    send_from(&store, Personal, "W1AW", "N7LEM");
    assert_eq!(send_from(&store, Personal, "N7LEM", "N7LEM"), ["/N7LEM/2", "/N7LEM/SENT/1"]);
}

#[test]
fn a_bulletin_that_arrives_from_elsewhere_is_in_its_senders_sent_area() {
    let store = test_store();
    let new = message::New {
        bid: message::Bid::new("17_GB7XYZ"),
        ..new_message(Bulletin, "G8BPQ", "WX", "Rain", NOW)
    };
    let id = store.create_message(new, "text").unwrap();
    assert_eq!(names(&store, id), ["/WX/1", "/G8BPQ/SENT/1"]);
}

#[test]
fn neither_number_of_a_message_removed_for_good_is_given_again() {
    let store = test_store();
    send_from(&store, Personal, "N7LEM", "K1ABC");
    store.kill_message(message::Id(1)).unwrap();
    assert_eq!(names(&store, message::Id(1)), ["/K1ABC/1", "/N7LEM/SENT/1"]);
    assert_eq!(purge(&store), [message::Id(1)]);
    assert_eq!(names(&store, message::Id(1)), [] as [String; 0]);
    assert_eq!(store.get_named(&name("N7LEM/SENT/1")).unwrap(), None);
    assert_eq!(send_from(&store, Personal, "N7LEM", "K1ABC"), ["/K1ABC/2", "/N7LEM/SENT/2"]);
}

fn n7lems_mail() -> Handle {
    let store = test_store();
    send_from(&store, Personal, "W1AW", "N7LEM");
    send_from(&store, Personal, "N7LEM", "K1ABC");
    send_from(&store, Bulletin, "N7LEM", "WX");
    send_from(&store, Personal, "N7LEM", "N7LEM");
    email_from(&store, "N7LEM");
    send_from(&store, Bulletin, "W1AW", "WX");
    store
}

#[test]
fn a_listing_of_one_area_gives_each_message_its_number_there() {
    let store = n7lems_mail();
    let n7lem = scope("N7LEM");
    let listed = |name: &str| picked(&store, &Selection::Area(area(name)), &n7lem);
    assert_eq!(listed("N7LEM"), ["/N7LEM/1", "/N7LEM/2"]);
    assert_eq!(listed("WX"), ["/WX/1", "/WX/2"]);
    assert_eq!(
        listed("N7LEM/SENT"),
        ["/N7LEM/SENT/1", "/N7LEM/SENT/2", "/N7LEM/SENT/3", "/N7LEM/SENT/4"]
    );
    assert_eq!(
        picked(&store, &selected("N7LEM/SENT/2-3,9"), &n7lem),
        ["/N7LEM/SENT/2", "/N7LEM/SENT/3"]
    );
    let bulletins = Selection::And(
        Box::new(Selection::Area(area("N7LEM/SENT"))),
        Box::new(Selection::Kind(Bulletin)),
    );
    assert_eq!(picked(&store, &bulletins, &n7lem), ["/N7LEM/SENT/2"]);
}

#[test]
fn a_listing_of_several_areas_gives_each_message_once_and_in_its_addressees_area_if_it_has_one() {
    let store = n7lems_mail();
    let all = ["/N7LEM/1", "/K1ABC/1", "/WX/1", "/N7LEM/2", "/N7LEM/SENT/4", "/WX/2"];
    assert_eq!(picked(&store, &Selection::All, &scope("N7LEM")), all);
    let sysop = Scope { requester: Requester::Sysop(who("KZ2X")), killed: false };
    assert_eq!(picked(&store, &Selection::All, &sysop), all);
    let from = Selection::From(sender("N7LEM"));
    assert_eq!(
        picked(&store, &from, &scope("N7LEM")),
        ["/K1ABC/1", "/WX/1", "/N7LEM/2", "/N7LEM/SENT/4"]
    );
    assert_eq!(picked(&store, &Selection::Mine, &scope("N7LEM")), ["/N7LEM/1", "/N7LEM/2"]);
}

#[test]
fn a_listing_that_names_two_areas_of_a_message_gives_it_once_in_its_addressees() {
    let store = n7lems_mail();
    let either = |a: &str, b: &str| {
        Selection::Or(Box::new(Selection::Area(area(a))), Box::new(Selection::Area(area(b))))
    };
    let expected = ["/N7LEM/SENT/1", "/WX/1", "/N7LEM/SENT/3", "/N7LEM/SENT/4", "/WX/2"];
    assert_eq!(picked(&store, &either("N7LEM/SENT", "WX"), &scope("N7LEM")), expected);
    assert_eq!(picked(&store, &either("WX", "N7LEM/SENT"), &scope("N7LEM")), expected);
}

#[test]
fn an_area_that_is_ruled_out_does_not_say_where_a_message_is_listed() {
    let store = n7lems_mail();
    let not_wx = Selection::Not(Box::new(Selection::Area(area("WX"))));
    let not_sent = Selection::Not(Box::new(Selection::Area(area("N7LEM/SENT"))));
    assert_eq!(
        picked(&store, &not_wx, &scope("N7LEM")),
        ["/N7LEM/1", "/K1ABC/1", "/N7LEM/2", "/N7LEM/SENT/4"]
    );
    assert_eq!(picked(&store, &not_sent, &scope("N7LEM")), ["/N7LEM/1", "/WX/2"]);
}

#[test]
fn nobody_but_its_sender_and_the_sysop_lists_a_sent_area() {
    let store = n7lems_mail();
    let to_the_net = message::New {
        dst: message::Destination::Email("list@example.com".parse().unwrap()),
        ..new_message(Bulletin, "N7LEM", "WX", "Test", NOW)
    };
    store.create_message(to_the_net, "text").unwrap();
    let sent = Selection::Area(area("N7LEM/SENT"));
    let numbers = selected("N7LEM/SENT/1-9");
    for call in ["K1ABC", "W1AW"] {
        assert_eq!(picked(&store, &sent, &scope(call)), [] as [String; 0], "{call}");
        assert_eq!(picked(&store, &numbers, &scope(call)), [] as [String; 0], "{call}");
        let bulletins = Selection::Bulletins(None);
        assert_eq!(picked(&store, &bulletins, &scope(call)), ["/WX/1", "/WX/2"], "{call}");
    }
    let sysop = Scope { requester: Requester::Sysop(who("KZ2X")), killed: false };
    for scope in [scope("N7LEM"), sysop] {
        assert_eq!(picked(&store, &sent, &scope).len(), 5);
        assert_eq!(picked(&store, &numbers, &scope).len(), 5);
    }
    let not_sent = Selection::Not(Box::new(sent));
    assert_eq!(picked(&store, &not_sent, &scope("K1ABC")), ["/K1ABC/1", "/WX/1", "/WX/2"]);
}

#[test]
fn what_one_user_sent_is_listed_by_number_in_their_sent_area_killed_messages_left_out() {
    let store = n7lems_mail();
    store.kill_message(message::Id(3)).unwrap();
    let sent = |since, limit| -> Vec<String> {
        let listed = store.list_sent(&who("N7LEM"), message::Id(since), limit).unwrap();
        listed.iter().map(|entry| entry.name.to_string()).collect()
    };
    assert_eq!(sent(0, 100), ["/N7LEM/SENT/1", "/N7LEM/SENT/3", "/N7LEM/SENT/4"]);
    assert_eq!(sent(2, 1), ["/N7LEM/SENT/3"]);
}

#[test]
fn a_radiogram_is_not_listed_among_what_its_sender_sent() {
    let store = n7lems_mail();
    let radiogram = new_message(message::Type::Traffic, "N7LEM", "19147", "PHILADELPHIA", NOW);
    let id = store.create_message(radiogram, "text").unwrap();
    let listed = store.list_sent(&who("N7LEM"), message::Id(0), 100).unwrap();
    assert_eq!(listed.len(), 4);
    assert!(listed.iter().all(|entry| entry.header.id != id));
}

#[test]
fn no_category_of_bulletins_is_a_sent_area() {
    let store = n7lems_mail();
    let categories = store.categories(None).unwrap();
    assert_eq!(categories.len(), 1);
    assert_eq!((categories[0].name.as_bstr(), categories[0].count), ("WX".into(), 2));
    let listed = store.list_bulletins("N7LEM/SENT", message::Id(0), 100).unwrap();
    assert_eq!(listed, []);
}

#[test]
fn a_serial_selects_its_message_in_the_area_it_is_listed_in_and_only_for_who_may_read_it() {
    let store = test_store();
    for (kind, to) in [(Bulletin, "WX"), (Personal, "N7LEM"), (Personal, "K1ABC")] {
        store.create_message(new_message(kind, "W1AW", to, "Test", NOW), "text").unwrap();
    }
    let serial = |id| Selection::Serial(message::Id(id));
    let n7lem = scope("N7LEM");
    assert_eq!(picked(&store, &serial(1), &n7lem), ["/WX/1"]);
    assert_eq!(picked(&store, &serial(2), &n7lem), ["/N7LEM/1"]);
    assert_eq!(picked(&store, &serial(3), &n7lem), [] as [String; 0]);
    assert_eq!(picked(&store, &serial(9), &n7lem), [] as [String; 0]);
}
