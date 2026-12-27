// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};

use super::*;
use message::Selection;
use message::Type::{Bulletin, Personal, Traffic};
use message::sequence::Name as SequenceName;
use messagesd_client::message::{AreaCounts, Requester, Scope, SequenceMark};
use messagesd_client::traffic::{Act, Disposition, Kind, Line};
use proptest::prelude::*;
use urf::station::testing::who;
use urf_mail::message::testing::{NOW, area, name, new_message, selected};

fn user(call: &str) -> Requester {
    Requester::User(who(call))
}

fn sysop() -> Requester {
    Requester::Sysop(who("N0SYS"))
}

fn handler() -> Requester {
    Requester::Handler(who("KZ2X"))
}

fn tag(store: &Handle, which: &str) {
    store.record(&name(which).into(), Act::Tagged, handler(), NOW).unwrap();
}

fn made(path: &str) -> message::MadeArea {
    area(path).try_into().unwrap()
}

fn send(store: &Handle, msg_type: message::Type, from: &str, to: &str) -> message::Id {
    store.create_message(new_message(msg_type, from, to, "Test", NOW), "text").unwrap()
}

fn mail_for_kz2x() -> Handle {
    let store = test_store();
    send(&store, Personal, "W1AW", "KZ2X");
    send(&store, Bulletin, "W1AW", "WX");
    send(&store, Personal, "KZ2X", "K1ABC");
    send(&store, Personal, "W1AW", "KZ2X");
    store.make_area(&made("KZ2X/SAVED"), user("KZ2X")).unwrap();
    store
}

fn types(store: &Handle, table: &str, column: &str) -> Vec<String> {
    let sql = format!("SELECT DISTINCT typeof({column}) FROM {table}");
    store
        .db
        .read(move |conn| {
            let types = conn
                .prepare_cached(&sql)?
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok::<_, StoreError>(types)
        })
        .unwrap()
}

#[test]
fn only_a_body_and_the_data_of_a_file_are_blobs() {
    let store = test_store();
    let new = message::New {
        from: urf_mail::message::testing::originator(b"M\xDCLLER"),
        dst: urf_mail::message::testing::station(b"J\xD6RG", b"M\xDCNCHEN.DEU.EU"),
        bid: message::Bid::new(b"1_M\xDCLLER"),
        subject: b"Tr\xE8s bien".into(),
        attachments: vec![urf_mail::Attachment::octet_stream(b"\xE9t\xE9.txt".into(), &b"73"[..])],
        ..new_message(Traffic, "W1AW", "KZ2X", "Test", NOW)
    };
    let id = store.create_message(new, "text").unwrap();
    store.enqueue_and_mark_routed(id, vec![], NOW).unwrap();
    let saved = message::Area::parse(b"/KZ2X/SAVED").unwrap();
    store.make_area(&saved.try_into().unwrap(), user("KZ2X")).unwrap();
    let line = Line::parse(b"par t\xE9l\xE9phone").unwrap();
    let disposed = Act::Disposed(Disposition { kind: Kind::Delivered, line });
    for act in [Act::Claimed, disposed.clone()] {
        store.record(&id.into(), act, handler(), NOW).unwrap();
    }
    let scope = Scope { requester: sysop(), killed: false };
    store
        .mark_sequence(&SequenceName::seen(), &Selection::All, SequenceMark::Add, &scope, NOW)
        .unwrap();

    assert_eq!(store.steps(&id.into(), handler()).unwrap()[1].act, disposed);
    for (table, column) in [
        ("message_headers", "from_call"),
        ("message_headers", "to_call"),
        ("message_headers", "at_bbs"),
        ("message_headers", "bid"),
        ("message_headers", "subject"),
        ("places", "area"),
        ("areas", "name"),
        ("made_areas", "name"),
        ("attachments", "name"),
        ("msg_bids", "bid"),
        ("sequences", "area"),
        ("traffic_steps WHERE line IS NOT NULL", "line"),
    ] {
        assert_eq!(types(&store, table, column), ["text"], "{column} of {table}");
    }
    assert_eq!(types(&store, "message_bodies", "body"), ["blob"]);
    assert_eq!(types(&store, "attachment_data", "data"), ["blob"]);
}

fn file(store: &Handle, from: &str, into: &str) -> Result<Vec<String>, String> {
    let filed = store.file(&[name(from)], &area(into), user("KZ2X"));
    filed.map(|names| shown(&names)).map_err(|e| e.to_string())
}

fn move_to(store: &Handle, from: &str, into: &str) -> Result<Vec<String>, String> {
    let moved = store.move_to(&[name(from)], &area(into), user("KZ2X"));
    moved.map(|names| shown(&names)).map_err(|e| e.to_string())
}

fn unfile(store: &Handle, which: &str) -> Result<(), String> {
    store.unfile(&[name(which)], user("KZ2X")).map_err(|e| e.to_string())
}

fn discard(store: &Handle, from: &str, id: u32) -> Result<(), String> {
    store.discard(&area(from), &[message::Id(id)], user("KZ2X")).map_err(|e| e.to_string())
}

fn shown(names: &[message::Name]) -> Vec<String> {
    names.iter().map(ToString::to_string).collect()
}

fn places(store: &Handle, id: u32) -> Vec<String> {
    shown(&store.places(message::Id(id)).unwrap())
}

fn killed(store: &Handle, id: u32) -> bool {
    store.get_header(message::Id(id)).unwrap().unwrap().killed
}

fn picked(store: &Handle, which: &Selection, requester: Requester) -> Vec<String> {
    let scope = Scope { requester, killed: false };
    let entries = store.select(which, &scope, NOW).unwrap();
    entries.iter().map(|entry| entry.name.to_string()).collect()
}

fn mark_seen(store: &Handle, which: &str, requester: Requester) {
    let scope = Scope { requester, killed: false };
    let seen = SequenceName::seen();
    store.mark_sequence(&seen, &selected(which), SequenceMark::Add, &scope, NOW).unwrap();
}

fn counts(path: &str, count: usize, new: usize) -> AreaCounts {
    AreaCounts { area: area(path), count, new }
}

fn areas_under(store: &Handle, call: &str) -> Vec<AreaCounts> {
    store.made_areas(&who(call), user(call)).unwrap()
}

#[test]
fn an_area_that_a_user_makes_is_there_with_nothing_in_it_until_it_is_removed() {
    let store = test_store();
    store.make_area(&made("KZ2X/SAVED"), user("KZ2X")).unwrap();
    assert_eq!(areas_under(&store, "KZ2X"), [counts("KZ2X/SAVED", 0, 0)]);
    assert_eq!(areas_under(&store, "W1AW"), []);
    store.remove_area(&made("KZ2X/SAVED"), user("KZ2X")).unwrap();
    assert_eq!(areas_under(&store, "KZ2X"), []);
}

#[test]
fn an_area_is_made_with_those_above_it_that_are_not_there() {
    let store = test_store();
    store.make_area(&made("KZ2X/SAVED/NETS/HF"), user("KZ2X")).unwrap();
    assert_eq!(
        areas_under(&store, "KZ2X"),
        [
            counts("KZ2X/SAVED", 0, 0),
            counts("KZ2X/SAVED/NETS", 0, 0),
            counts("KZ2X/SAVED/NETS/HF", 0, 0),
        ]
    );
    let again = store.make_area(&made("KZ2X/SAVED/NETS"), user("KZ2X")).unwrap_err();
    assert_eq!(again.to_string(), "there is already an area /KZ2X/SAVED/NETS");
}

#[test]
fn an_area_with_areas_under_it_is_not_removed() {
    let store = test_store();
    store.make_area(&made("KZ2X/SAVED/NETS"), user("KZ2X")).unwrap();
    let refused = store.remove_area(&made("KZ2X/SAVED"), user("KZ2X")).unwrap_err();
    assert_eq!(refused.to_string(), "area /KZ2X/SAVED is not empty");
    store.remove_area(&made("KZ2X/SAVED/NETS"), user("KZ2X")).unwrap();
    store.remove_area(&made("KZ2X/SAVED"), user("KZ2X")).unwrap();
    assert_eq!(areas_under(&store, "KZ2X"), []);
}

#[test]
fn an_area_with_a_message_is_not_removed_and_one_whose_messages_are_killed_is() {
    let store = mail_for_kz2x();
    move_to(&store, "KZ2X/1", "KZ2X/SAVED").unwrap();
    let refused = store.remove_area(&made("KZ2X/SAVED"), user("KZ2X")).unwrap_err();
    assert_eq!(refused.to_string(), "area /KZ2X/SAVED is not empty");
    store.kill_message(message::Id(1)).unwrap();
    store.remove_area(&made("KZ2X/SAVED"), user("KZ2X")).unwrap();
    assert_eq!(areas_under(&store, "KZ2X"), []);
}

#[test]
fn an_area_that_nobody_made_is_not_removed() {
    let store = test_store();
    let refused = store.remove_area(&made("KZ2X/SAVED"), user("KZ2X")).unwrap_err();
    assert_eq!(refused.to_string(), "there is no area /KZ2X/SAVED");
}

#[test]
fn nobody_but_the_user_and_the_sysop_makes_lists_or_removes_an_area_of_the_users() {
    let store = test_store();
    let saved = made("KZ2X/SAVED");
    for other in [user("W1AW"), Requester::Anonymous] {
        let refused = store.make_area(&saved, other).unwrap_err();
        assert_eq!(refused.to_string(), "area /KZ2X/SAVED is not this user's");
    }
    store.make_area(&saved, sysop()).unwrap();
    for other in [user("W1AW"), Requester::Anonymous] {
        assert_eq!(store.made_areas(&who("KZ2X"), other).unwrap(), []);
        let refused = store.remove_area(&saved, other).unwrap_err();
        assert_eq!(refused.to_string(), "area /KZ2X/SAVED is not this user's");
    }
    let listed = store.made_areas(&who("KZ2X"), sysop()).unwrap();
    assert_eq!(listed, [counts("KZ2X/SAVED", 0, 0)]);
    store.remove_area(&saved, sysop()).unwrap();
}

#[test]
fn a_filed_message_has_a_place_more_and_a_moved_one_has_another_place() {
    let store = mail_for_kz2x();
    assert_eq!(file(&store, "WX/1", "KZ2X/SAVED").unwrap(), ["/KZ2X/SAVED/1"]);
    assert_eq!(move_to(&store, "KZ2X/1", "KZ2X/SAVED").unwrap(), ["/KZ2X/SAVED/2"]);
    assert_eq!(file(&store, "KZ2X/SENT/1", "KZ2X/SAVED").unwrap(), ["/KZ2X/SAVED/3"]);
    assert_eq!(places(&store, 2), ["/WX/1", "/W1AW/SENT/2", "/KZ2X/SAVED/1"]);
    assert_eq!(places(&store, 1), ["/W1AW/SENT/1", "/KZ2X/SAVED/2"]);
    assert_eq!(places(&store, 3), ["/K1ABC/1", "/KZ2X/SENT/1", "/KZ2X/SAVED/3"]);
    assert_eq!(areas_under(&store, "KZ2X"), [counts("KZ2X/SAVED", 3, 3)]);
}

#[test]
fn a_made_area_counts_the_messages_that_the_reader_is_shown_there() {
    let store = mail_for_kz2x();
    let saved = Selection::Area(area("KZ2X/SAVED"));
    for from in ["KZ2X/1", "WX/1", "KZ2X/SENT/1"] {
        file(&store, from, "KZ2X/SAVED").unwrap();
    }
    for id in 1..=3 {
        store.hold_message(message::Id(id)).unwrap();
    }
    assert_eq!(picked(&store, &saved, user("KZ2X")), ["/KZ2X/SAVED/3"]);
    assert_eq!(areas_under(&store, "KZ2X"), [counts("KZ2X/SAVED", 1, 1)]);
    let sysops = store.made_areas(&who("KZ2X"), sysop()).unwrap();
    assert_eq!(sysops, [counts("KZ2X/SAVED", 3, 3)]);
}

#[test]
fn a_message_filed_where_it_is_already_keeps_the_number_it_has() {
    let store = mail_for_kz2x();
    file(&store, "WX/1", "KZ2X/SAVED").unwrap();
    assert_eq!(file(&store, "WX/1", "KZ2X/SAVED").unwrap(), ["/KZ2X/SAVED/1"]);
    assert_eq!(file(&store, "KZ2X/SAVED/1", "KZ2X/SAVED").unwrap(), ["/KZ2X/SAVED/1"]);
    assert_eq!(move_to(&store, "KZ2X/SAVED/1", "KZ2X/SAVED").unwrap(), ["/KZ2X/SAVED/1"]);
    assert_eq!(places(&store, 2), ["/WX/1", "/W1AW/SENT/2", "/KZ2X/SAVED/1"]);
}

#[test]
fn a_number_in_a_made_area_is_not_given_again_when_its_message_leaves_or_the_area_is_made_again() {
    let store = mail_for_kz2x();
    assert_eq!(file(&store, "WX/1", "KZ2X/SAVED").unwrap(), ["/KZ2X/SAVED/1"]);
    unfile(&store, "KZ2X/SAVED/1").unwrap();
    assert_eq!(file(&store, "WX/1", "KZ2X/SAVED").unwrap(), ["/KZ2X/SAVED/2"]);
    unfile(&store, "KZ2X/SAVED/2").unwrap();
    store.remove_area(&made("KZ2X/SAVED"), user("KZ2X")).unwrap();
    store.make_area(&made("KZ2X/SAVED"), user("KZ2X")).unwrap();
    assert_eq!(file(&store, "WX/1", "KZ2X/SAVED").unwrap(), ["/KZ2X/SAVED/3"]);
    assert_eq!(store.get_named(&name("KZ2X/SAVED/1")).unwrap(), None);
}

fn listed(store: &Handle, path: &str) -> (u32, Vec<String>) {
    let listed = store.list_area(&area(path), user("KZ2X"), NOW).unwrap();
    let names: Vec<message::Name> = listed.entries.into_iter().map(|entry| entry.name).collect();
    (listed.next_number.get(), shown(&names))
}

#[test]
fn an_areas_next_number_stays_when_its_last_message_leaves_or_is_killed() {
    let store = mail_for_kz2x();
    assert_eq!(listed(&store, "KZ2X/SAVED"), (1, vec![]));
    assert_eq!(listed(&store, "KZ2X"), (3, vec!["/KZ2X/1".to_owned(), "/KZ2X/2".to_owned()]));
    move_to(&store, "KZ2X/2", "KZ2X/SAVED").unwrap();
    assert_eq!(listed(&store, "KZ2X/SAVED"), (2, vec!["/KZ2X/SAVED/1".to_owned()]));
    assert_eq!(listed(&store, "KZ2X"), (3, vec!["/KZ2X/1".to_owned()]));
    store.kill_message(message::Id(1)).unwrap();
    assert_eq!(listed(&store, "KZ2X"), (3, vec![]));
    assert_eq!(move_to(&store, "KZ2X/SAVED/1", "KZ2X").unwrap(), ["/KZ2X/3"]);
    assert_eq!(listed(&store, "KZ2X/SAVED"), (2, vec![]));
}

#[test]
fn an_area_that_never_had_a_message_gives_the_number_one_next() {
    let store = mail_for_kz2x();
    assert_eq!(listed(&store, "DX"), (1, vec![]));
}

#[test]
fn an_area_lists_only_what_the_user_may_read_and_the_number_that_it_gives_next() {
    let store = mail_for_kz2x();
    send(&store, Personal, "W1AW", "K1ABC");
    assert_eq!(listed(&store, "K1ABC"), (3, vec!["/K1ABC/1".to_owned()]));
}

#[test]
fn a_message_that_was_moved_out_of_an_area_its_header_gives_it_can_be_moved_back() {
    let store = mail_for_kz2x();
    move_to(&store, "KZ2X/1", "KZ2X/SAVED").unwrap();
    assert_eq!(move_to(&store, "KZ2X/SAVED/1", "KZ2X").unwrap(), ["/KZ2X/3"]);
    move_to(&store, "KZ2X/SENT/1", "KZ2X/SAVED").unwrap();
    assert_eq!(move_to(&store, "KZ2X/SAVED/2", "KZ2X/SENT").unwrap(), ["/KZ2X/SENT/2"]);
}

#[test]
fn an_area_that_follows_from_the_header_takes_no_other_message() {
    let store = mail_for_kz2x();
    assert_eq!(
        file(&store, "WX/1", "KZ2X").unwrap_err(),
        "area /KZ2X takes only the messages that belong in it"
    );
    assert_eq!(
        file(&store, "KZ2X/1", "KZ2X/SENT").unwrap_err(),
        "area /KZ2X/SENT takes only the messages that belong in it"
    );
}

#[test]
fn a_message_is_filed_only_in_an_area_that_is_there_and_is_the_users() {
    let store = mail_for_kz2x();
    store.make_area(&made("W1AW/SAVED"), user("W1AW")).unwrap();
    assert_eq!(file(&store, "WX/1", "KZ2X/OTHER").unwrap_err(), "there is no area /KZ2X/OTHER");
    assert_eq!(
        file(&store, "WX/1", "W1AW/SAVED").unwrap_err(),
        "area /W1AW/SAVED is not this user's"
    );
    assert_eq!(file(&store, "WX/1", "DX").unwrap_err(), "area /DX is not this user's");
    assert_eq!(places(&store, 2), ["/WX/1", "/W1AW/SENT/2"]);
}

#[test]
fn a_message_is_moved_only_out_of_an_area_of_the_same_user() {
    let store = mail_for_kz2x();
    assert_eq!(move_to(&store, "WX/1", "KZ2X/SAVED").unwrap_err(), "area /WX is not this user's");
    assert_eq!(unfile(&store, "WX/1").unwrap_err(), "area /WX is not this user's");
    assert_eq!(places(&store, 2), ["/WX/1", "/W1AW/SENT/2"]);
}

#[test]
fn what_is_absent_killed_or_not_the_users_to_read_is_not_filed() {
    let store = mail_for_kz2x();
    let other = send(&store, Personal, "W1AW", "K1ABC");
    store.kill_message(message::Id(1)).unwrap();
    assert_eq!(file(&store, "WX/9", "KZ2X/SAVED").unwrap_err(), "there is no message /WX/9");
    assert_eq!(file(&store, "KZ2X/1", "KZ2X/SAVED").unwrap_err(), "there is no message /KZ2X/1");
    assert_eq!(
        file(&store, "K1ABC/2", "KZ2X/SAVED").unwrap_err(),
        format!("message {other} is not this user's")
    );
}

#[test]
fn the_sysop_files_for_a_user_only_what_that_user_may_read() {
    let store = mail_for_kz2x();
    let other = send(&store, Personal, "W1AW", "K1ABC");
    let saved = area("KZ2X/SAVED");
    let filed = store.file(&[name("KZ2X/1")], &saved, sysop()).unwrap();
    assert_eq!(shown(&filed), ["/KZ2X/SAVED/1"]);
    let refused = store.file(&[name("K1ABC/2")], &saved, sysop()).unwrap_err();
    assert_eq!(refused.to_string(), format!("message {other} is not this user's"));
}

#[test]
fn several_messages_are_filed_together_or_not_at_all() {
    let store = mail_for_kz2x();
    let saved = area("KZ2X/SAVED");
    let refused = store.file(&[name("KZ2X/1"), name("KZ2X/9")], &saved, user("KZ2X"));
    assert_eq!(refused.unwrap_err().to_string(), "there is no message /KZ2X/9");
    assert_eq!(areas_under(&store, "KZ2X"), [counts("KZ2X/SAVED", 0, 0)]);
    let filed = store.file(&[name("KZ2X/2"), name("WX/1")], &saved, user("KZ2X")).unwrap();
    assert_eq!(shown(&filed), ["/KZ2X/SAVED/1", "/KZ2X/SAVED/2"]);
}

#[test]
fn a_message_takes_its_users_marks_along_and_nobody_elses() {
    let store = mail_for_kz2x();
    mark_seen(&store, "WX/1", user("KZ2X"));
    mark_seen(&store, "WX/1", user("W1AW"));
    file(&store, "WX/1", "KZ2X/SAVED").unwrap();
    file(&store, "KZ2X/1", "KZ2X/SAVED").unwrap();
    assert_eq!(areas_under(&store, "KZ2X"), [counts("KZ2X/SAVED", 2, 1)]);
    let of_w1aw: Vec<String> =
        store.sequences(&who("W1AW")).unwrap().iter().map(|s| s.area.to_string()).collect();
    assert_eq!(of_w1aw, ["/WX"]);
}

#[test]
fn the_marks_in_an_area_go_when_a_message_leaves_it() {
    let store = mail_for_kz2x();
    mark_seen(&store, "KZ2X/1", user("KZ2X"));
    move_to(&store, "KZ2X/1", "KZ2X/SAVED").unwrap();
    let kept: Vec<(String, usize)> = store
        .sequences(&who("KZ2X"))
        .unwrap()
        .into_iter()
        .map(|s| (s.area.to_string(), s.members))
        .collect();
    assert_eq!(kept, [("/KZ2X/SAVED".to_owned(), 1)]);
}

#[test]
fn a_message_of_the_users_stays_in_one_of_their_areas_and_anothers_bulletin_need_not() {
    let store = mail_for_kz2x();
    assert_eq!(
        unfile(&store, "KZ2X/1").unwrap_err(),
        "message /KZ2X/1 is in no other area of its user's"
    );
    file(&store, "KZ2X/1", "KZ2X/SAVED").unwrap();
    unfile(&store, "KZ2X/1").unwrap();
    assert_eq!(
        unfile(&store, "KZ2X/SAVED/1").unwrap_err(),
        "message /KZ2X/SAVED/1 is in no other area of its user's"
    );
    file(&store, "WX/1", "KZ2X/SAVED").unwrap();
    unfile(&store, "KZ2X/SAVED/2").unwrap();
    assert_eq!(places(&store, 2), ["/WX/1", "/W1AW/SENT/2"]);
}

#[test]
fn a_message_in_another_of_the_users_areas_is_discarded_from_one_and_not_killed() {
    let store = mail_for_kz2x();
    file(&store, "KZ2X/1", "KZ2X/SAVED").unwrap();
    discard(&store, "KZ2X", 1).unwrap();
    assert_eq!(places(&store, 1), ["/W1AW/SENT/1", "/KZ2X/SAVED/1"]);
    assert!(!killed(&store, 1));
    discard(&store, "KZ2X/SAVED", 1).unwrap();
    assert_eq!(places(&store, 1), ["/W1AW/SENT/1", "/KZ2X/SAVED/1"]);
    assert!(killed(&store, 1));
}

#[test]
fn a_bulletin_that_a_user_filed_is_discarded_and_stays_in_its_own_area() {
    let store = mail_for_kz2x();
    file(&store, "WX/1", "KZ2X/SAVED").unwrap();
    discard(&store, "KZ2X/SAVED", 2).unwrap();
    assert_eq!(places(&store, 2), ["/WX/1", "/W1AW/SENT/2"]);
    assert!(!killed(&store, 2));
    assert_eq!(discard(&store, "WX", 2).unwrap_err(), "message 2 is not this user's");
}

#[test]
fn a_message_that_is_not_in_the_area_is_not_discarded_from_it() {
    let store = mail_for_kz2x();
    discard(&store, "KZ2X/SAVED", 1).unwrap();
    assert_eq!(places(&store, 1), ["/KZ2X/1", "/W1AW/SENT/1"]);
    assert!(!killed(&store, 1));
}

#[test]
fn a_made_area_is_listed_like_any_other_and_nobody_else_sees_what_is_in_it() {
    let store = mail_for_kz2x();
    file(&store, "WX/1", "KZ2X/SAVED").unwrap();
    move_to(&store, "KZ2X/1", "KZ2X/SAVED").unwrap();
    let saved = Selection::Area(area("KZ2X/SAVED"));
    let in_order_of_arrival = ["/KZ2X/SAVED/2", "/KZ2X/SAVED/1"];
    assert_eq!(picked(&store, &saved, user("KZ2X")), in_order_of_arrival);
    assert_eq!(picked(&store, &saved, sysop()), in_order_of_arrival);
    assert_eq!(picked(&store, &selected("KZ2X/SAVED/2"), user("KZ2X")), ["/KZ2X/SAVED/2"]);
    for other in [user("W1AW"), Requester::Anonymous] {
        assert_eq!(picked(&store, &saved, other), [] as [String; 0]);
        assert_eq!(picked(&store, &selected("KZ2X/SAVED/1-9"), other), [] as [String; 0]);
    }
}

#[test]
fn a_moved_message_is_listed_where_each_of_its_readers_may_find_it() {
    let store = mail_for_kz2x();
    move_to(&store, "KZ2X/1", "KZ2X/SAVED").unwrap();
    let all = |requester| picked(&store, &Selection::All, requester);
    assert_eq!(all(user("KZ2X")), ["/KZ2X/SAVED/1", "/WX/1", "/K1ABC/1", "/KZ2X/2"]);
    assert_eq!(all(user("W1AW")), ["/W1AW/SENT/1", "/WX/1", "/KZ2X/2"]);
    assert_eq!(all(Requester::Anonymous), ["/WX/1"]);
    assert_eq!(picked(&store, &Selection::Mine, user("KZ2X")), ["/KZ2X/SAVED/1", "/KZ2X/2"]);
}

#[test]
fn a_filed_message_that_is_removed_for_good_leaves_its_made_area() {
    let store = mail_for_kz2x();
    file(&store, "WX/1", "KZ2X/SAVED").unwrap();
    store.kill_message(message::Id(2)).unwrap();
    store.run_housekeeping(SignedDuration::from_hours(24), NOW).unwrap();
    assert_eq!(places(&store, 2), [] as [String; 0]);
    assert_eq!(areas_under(&store, "KZ2X"), [counts("KZ2X/SAVED", 0, 0)]);
    assert_eq!(file(&store, "KZ2X/1", "KZ2X/SAVED").unwrap(), ["/KZ2X/SAVED/2"]);
}

#[test]
fn nobody_files_moves_unfiles_or_discards_a_radiogram() {
    let store = test_store();
    send(&store, Traffic, "KZ2X", "KZ2X");
    store.make_area(&made("KZ2X/SAVED"), user("KZ2X")).unwrap();
    let (own, saved) = (area("KZ2X"), area("KZ2X/SAVED"));
    let which = [name("KZ2X/1")];
    for requester in [user("KZ2X"), handler(), sysop()] {
        let answers = [
            store.file(&which, &saved, requester).map(drop),
            store.move_to(&which, &saved, requester).map(drop),
            store.unfile(&which, requester),
            store.discard(&own, &[message::Id(1)], requester),
        ];
        for answer in answers {
            assert_eq!(answer.unwrap_err().to_string(), "message 1 is not this user's");
        }
    }
    assert_eq!(places(&store, 1), ["/KZ2X/1", "/KZ2X/SENT/1"]);
    assert!(!killed(&store, 1));
}

#[test]
fn a_message_that_is_tagged_as_a_radiogram_is_left_only_in_the_areas_its_header_gives_it() {
    let store = mail_for_kz2x();
    move_to(&store, "KZ2X/1", "KZ2X/SAVED").unwrap();
    file(&store, "WX/1", "KZ2X/SAVED").unwrap();
    mark_seen(&store, "KZ2X/SAVED/1-2", user("KZ2X"));
    tag(&store, "KZ2X/SAVED/1");
    tag(&store, "WX/1");
    assert_eq!(places(&store, 1), ["/KZ2X/3", "/W1AW/SENT/1"]);
    assert_eq!(places(&store, 2), ["/WX/1", "/W1AW/SENT/2"]);
    assert!(store.sequences(&who("KZ2X")).unwrap().is_empty());
    store.remove_area(&made("KZ2X/SAVED"), user("KZ2X")).unwrap();
}

#[test]
fn a_message_whose_tag_is_taken_off_can_be_filed_again() {
    let store = mail_for_kz2x();
    file(&store, "WX/1", "KZ2X/SAVED").unwrap();
    tag(&store, "WX/1");
    store.record(&name("WX/1").into(), Act::Untagged, handler(), NOW).unwrap();
    assert_eq!(places(&store, 2), ["/WX/1", "/W1AW/SENT/2"]);
    assert_eq!(file(&store, "WX/1", "KZ2X/SAVED").unwrap(), ["/KZ2X/SAVED/2"]);
}

const AREAS: [&str; 5] = ["/KZ2X", "/KZ2X/SENT", "/KZ2X/SAVED", "/KZ2X/SAVED/NETS", "/WX"];

#[derive(Debug, Clone, Copy)]
enum Step {
    File { from: usize, message: u32, into: usize },
    Move { from: usize, message: u32, into: usize },
    Unfile { from: usize, message: u32 },
    Seen { from: usize, message: u32 },
}

fn step() -> impl Strategy<Value = Step> {
    let place = || (0..AREAS.len(), 1u32..=6);
    prop_oneof![
        (place(), 0..AREAS.len()).prop_map(|((from, message), into)| Step::File {
            from,
            message,
            into
        }),
        (place(), 0..AREAS.len()).prop_map(|((from, message), into)| Step::Move {
            from,
            message,
            into
        }),
        place().prop_map(|(from, message)| Step::Unfile { from, message }),
        place().prop_map(|(from, message)| Step::Seen { from, message }),
    ]
}

type Row = (String, u32, u32);

fn numbered(store: &Handle) -> BTreeSet<Row> {
    let of = |id: u32| {
        let places = store.places(message::Id(id)).unwrap();
        places.into_iter().map(move |place| (place.area.to_string(), place.number.get(), id))
    };
    (1..=6).flat_map(of).collect()
}

fn seen(store: &Handle) -> BTreeSet<(String, u32)> {
    store
        .db
        .read(|conn| {
            let rows = conn
                .prepare_cached("SELECT area, msg_id FROM sequences WHERE operator = 'KZ2X'")?
                .query_map([], |row| Ok((super::super::area(row, 0)?.to_string(), row.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            Ok::<_, StoreError>(rows)
        })
        .unwrap()
}

fn elsewhere<T: Clone + Ord>(
    rows: &BTreeSet<T>,
    area: impl Fn(&T) -> &str,
    touched: &[&str],
) -> BTreeSet<T> {
    rows.iter().filter(|row| !touched.contains(&area(row))).cloned().collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn filing_and_taking_out_leave_every_other_areas_numbers_and_marks_as_they_were(
        steps in proptest::collection::vec(step(), 1..24),
    ) {
        let store = test_store();
        for (msg_type, from, to) in [
            (Personal, "W1AW", "KZ2X"),
            (Personal, "KZ2X", "K1ABC"),
            (Personal, "KZ2X", "KZ2X"),
            (Bulletin, "W1AW", "WX"),
            (Bulletin, "KZ2X", "WX"),
            (Personal, "W1AW", "K1ABC"),
        ] {
            send(&store, msg_type, from, to);
        }
        store.make_area(&made("KZ2X/SAVED/NETS"), user("KZ2X")).unwrap();
        let mut given: BTreeMap<(String, u32), u32> = BTreeMap::new();
        for step in steps {
            let (numbers_before, seen_before) = (numbered(&store), seen(&store));
            let place_of = |from: usize, message: u32| {
                numbers_before
                    .iter()
                    .find(|(area, _, id)| area == AREAS[from] && *id == message)
                    .map(|(area, number, _)| name(format!("{area}/{number}")))
            };
            let kz2x = user("KZ2X");
            let touched = match step {
                Step::File { from, message, into } => {
                    let Some(place) = place_of(from, message) else { continue };
                    let _refused_or_filed = store.file(&[place], &area(AREAS[into]), kz2x);
                    vec![AREAS[into]]
                }
                Step::Move { from, message, into } => {
                    let Some(place) = place_of(from, message) else { continue };
                    let _refused_or_moved = store.move_to(&[place], &area(AREAS[into]), kz2x);
                    vec![AREAS[from], AREAS[into]]
                }
                Step::Unfile { from, message } => {
                    let Some(place) = place_of(from, message) else { continue };
                    let _refused_or_taken_out = store.unfile(&[place], kz2x);
                    vec![AREAS[from]]
                }
                Step::Seen { from, message } => {
                    let Some(place) = place_of(from, message) else { continue };
                    mark_seen(&store, &place.to_string(), kz2x);
                    continue;
                }
            };
            let (numbers, marks) = (numbered(&store), seen(&store));
            prop_assert_eq!(
                elsewhere(&numbers, |row| &row.0, &touched),
                elsewhere(&numbers_before, |row| &row.0, &touched)
            );
            prop_assert_eq!(
                elsewhere(&marks, |row| &row.0, &touched),
                elsewhere(&seen_before, |row| &row.0, &touched)
            );
            for (area, number, id) in numbers_before.iter().chain(&numbers) {
                let first = *given.entry((area.clone(), *number)).or_insert(*id);
                prop_assert_eq!(first, *id, "{}/{} was given twice", area, number);
            }
            for id in [1, 2, 3, 5] {
                let theirs = numbers.iter().any(|row| row.2 == id && row.0.starts_with("/KZ2X"));
                prop_assert!(theirs, "message {} is in no area of KZ2X's", id);
            }
        }
    }
}
