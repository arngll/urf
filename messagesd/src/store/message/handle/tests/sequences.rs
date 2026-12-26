// SPDX-License-Identifier: ISC

use super::*;
use message::Selection;
use message::Type::{Bulletin, Personal};
use message::sequence::Name;
use messagesd_client::message::SequenceMark::{Add, Delete};
use messagesd_client::message::{Requester, Scope, Sequence, SequenceMark};
use urf::station::testing::who;
use urf_mail::message::testing::{NOW, name, new_message, recipient, selected};

fn reader(call: &str) -> Scope {
    Scope { requester: Requester::User(who(call)), killed: false }
}

fn sysop(call: &str) -> Scope {
    Scope { requester: Requester::Sysop(who(call)), killed: false }
}

fn category(name: &str) -> Selection {
    Selection::Bulletins(Some(recipient(name)))
}

fn picked(store: &Handle, which: &Selection, scope: &Scope) -> Vec<u32> {
    store.select(which, scope, NOW).unwrap().iter().map(|entry| entry.header.id.0).collect()
}

fn todo() -> Name {
    "todo".parse().unwrap()
}

fn mark(
    store: &Handle,
    name: &Name,
    which: &Selection,
    mark: SequenceMark,
    scope: &Scope,
) -> usize {
    store.mark_sequence(name, which, mark, scope, NOW).unwrap()
}

fn new(store: &Handle, scope: &Scope) -> Vec<u32> {
    picked(store, &Selection::New, scope)
}

fn members(store: &Handle, name: Name, scope: &Scope) -> Vec<u32> {
    picked(store, &Selection::Sequence(name), scope)
}

fn sequence(area: &str, name: Name, members: usize) -> Sequence {
    Sequence { area: urf_mail::message::testing::area(area), name, members }
}

fn rows(store: &Handle) -> Vec<(String, String, String, u32)> {
    store
        .db
        .read(|conn| {
            let rows = conn.prepare_cached(
                "SELECT operator, area, name, msg_id FROM sequences ORDER BY operator, name, msg_id",
            )?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
            Ok::<_, StoreError>(rows)
        })
        .unwrap()
}

fn row(operator: &str, area: &str, name: &str, id: u32) -> (String, String, String, u32) {
    (operator.to_owned(), area.to_owned(), name.to_owned(), id)
}

fn mailbox() -> Handle {
    let store = test_store();
    for (msg_type, to) in [
        (Bulletin, "WX"),
        (Bulletin, "ALL"),
        (Personal, "N7LEM"),
        (Personal, "VK2DOT"),
        (Bulletin, "WX"),
    ] {
        store.create_message(new_message(msg_type, "W1AW", to, "Test", NOW), "text").unwrap();
    }
    store
}

#[test]
fn everything_a_user_may_read_is_new_until_they_have_seen_it() {
    let store = mailbox();
    assert_eq!(new(&store, &reader("N7LEM")), [1, 2, 3, 5]);
    assert_eq!(members(&store, Name::seen(), &reader("N7LEM")), [] as [u32; 0]);
    assert_eq!(store.sequences(&who("N7LEM")).unwrap(), []);
}

#[test]
fn marking_one_area_seen_leaves_the_others_new() {
    let store = mailbox();
    let n7lem = reader("N7LEM");
    assert_eq!(mark(&store, &Name::seen(), &category("WX"), Add, &n7lem), 2);
    assert_eq!(members(&store, Name::seen(), &n7lem), [1, 5]);
    assert_eq!(new(&store, &n7lem), [2, 3]);
}

#[test]
fn a_member_is_kept_under_the_area_of_its_message() {
    let store = mailbox();
    assert_eq!(mark(&store, &Name::seen(), &Selection::All, Add, &reader("N7LEM")), 4);
    assert_eq!(
        rows(&store),
        [
            row("N7LEM", "/WX", "seen", 1),
            row("N7LEM", "/ALL", "seen", 2),
            row("N7LEM", "/N7LEM", "seen", 3),
            row("N7LEM", "/WX", "seen", 5),
        ]
    );
}

#[test]
fn a_message_already_in_a_sequence_is_not_added_again() {
    let store = mailbox();
    let n7lem = reader("N7LEM");
    assert_eq!(mark(&store, &todo(), &selected("WX/1 ALL/1"), Add, &n7lem), 2);
    assert_eq!(mark(&store, &todo(), &selected("WX/1 ALL/1"), Add, &n7lem), 0);
    assert_eq!(mark(&store, &todo(), &selected("ALL/1 N7LEM/1"), Add, &n7lem), 1);
    assert_eq!(members(&store, todo(), &n7lem), [1, 2, 3]);
}

#[test]
fn a_sequence_is_gone_when_its_last_member_is_taken_out() {
    let store = mailbox();
    let n7lem = reader("N7LEM");
    mark(&store, &todo(), &selected("WX/1 ALL/1"), Add, &n7lem);
    assert_eq!(mark(&store, &todo(), &selected("ALL/1 N7LEM/1"), Delete, &n7lem), 1);
    assert_eq!(members(&store, todo(), &n7lem), [1]);
    assert_eq!(mark(&store, &todo(), &Selection::Sequence(todo()), Delete, &n7lem), 1);
    assert_eq!(store.sequences(&who("N7LEM")).unwrap(), []);
}

#[test]
fn a_message_taken_out_of_seen_is_new_again() {
    let store = mailbox();
    let n7lem = reader("N7LEM");
    mark(&store, &Name::seen(), &Selection::All, Add, &n7lem);
    assert_eq!(mark(&store, &Name::seen(), &selected("N7LEM/1"), Delete, &n7lem), 1);
    assert_eq!(new(&store, &n7lem), [3]);
}

#[test]
fn a_sequence_other_than_seen_does_not_change_what_is_new() {
    let store = mailbox();
    let n7lem = reader("N7LEM");
    mark(&store, &todo(), &Selection::All, Add, &n7lem);
    assert_eq!(new(&store, &n7lem), [1, 2, 3, 5]);
    mark(&store, &Name::seen(), &Selection::All, Add, &n7lem);
    mark(&store, &todo(), &Selection::All, Delete, &n7lem);
    assert_eq!(new(&store, &n7lem), [] as [u32; 0]);
}

#[test]
fn a_user_marks_only_the_messages_they_may_read() {
    let store = mailbox();
    let theirs = selected("VK2DOT/1");
    assert_eq!(mark(&store, &todo(), &theirs, Add, &reader("N7LEM")), 0);
    assert_eq!(mark(&store, &todo(), &theirs, Add, &sysop("N7LEM")), 1);
    assert_eq!(mark(&store, &todo(), &theirs, Add, &reader("VK2DOT")), 1);
}

#[test]
fn a_message_held_or_killed_and_then_restored_is_new() {
    let store = mailbox();
    store.hold_message(message::Id(1)).unwrap();
    store.kill_message(message::Id(2)).unwrap();
    store.unhold_message(message::Id(1), NOW).unwrap();
    store.unkill_message(message::Id(2)).unwrap();
    assert_eq!(new(&store, &reader("N7LEM")), [1, 2, 3, 5]);
}

#[test]
fn one_users_sequences_are_not_anothers() {
    let store = mailbox();
    let (n7lem, vk2dot) = (reader("N7LEM"), reader("VK2DOT"));
    mark(&store, &Name::seen(), &Selection::All, Add, &n7lem);
    assert_eq!(new(&store, &vk2dot), [1, 2, 4, 5]);
    assert_eq!(store.sequences(&who("VK2DOT")).unwrap(), []);
    assert_eq!(mark(&store, &Name::seen(), &Selection::All, Delete, &vk2dot), 0);
    assert_eq!(new(&store, &n7lem), [] as [u32; 0]);
}

#[test]
fn a_message_removed_for_good_leaves_every_sequence() {
    let store = mailbox();
    mark(&store, &Name::seen(), &category("WX"), Add, &reader("N7LEM"));
    mark(&store, &todo(), &selected("WX/1"), Add, &reader("VK2DOT"));
    store.kill_message(message::Id(1)).unwrap();

    let (purged, _) = store.run_housekeeping(SignedDuration::from_hours(24), NOW).unwrap();

    assert_eq!(purged, [message::Id(1)]);
    assert_eq!(rows(&store), [row("N7LEM", "/WX", "seen", 5)]);
}

#[test]
fn the_sequences_are_listed_by_area_and_then_by_name_with_their_members() {
    let store = mailbox();
    let n7lem = reader("N7LEM");
    mark(&store, &todo(), &Selection::All, Add, &n7lem);
    mark(&store, &Name::seen(), &selected("WX/1 N7LEM/1"), Add, &n7lem);
    assert_eq!(
        store.sequences(&who("N7LEM")).unwrap(),
        [
            sequence("ALL", todo(), 1),
            sequence("N7LEM", Name::seen(), 1),
            sequence("N7LEM", todo(), 1),
            sequence("WX", Name::seen(), 1),
            sequence("WX", todo(), 2),
        ]
    );
}

fn read_at(store: &Handle, id: u32) -> Option<Timestamp> {
    store.get_header(message::Id(id)).unwrap().unwrap().read_at
}

fn show(store: &Handle, which: &str, scope: &Scope) -> Result<(), Error> {
    store.mark_shown(&name(which), at(1000), scope.requester)
}

#[test]
fn a_personal_message_shown_to_its_addressee_is_read_and_seen() {
    let store = mailbox();
    show(&store, "N7LEM/1", &reader("N7LEM")).unwrap();
    assert_eq!(read_at(&store, 3), Some(at(1000)));
    assert_eq!(rows(&store), [row("N7LEM", "/N7LEM", "seen", 3)]);
}

#[test]
fn a_bulletin_shown_is_seen_by_its_reader_and_not_marked_read() {
    let store = mailbox();
    show(&store, "WX/2", &reader("N7LEM")).unwrap();
    assert_eq!(read_at(&store, 5), None);
    assert_eq!(rows(&store), [row("N7LEM", "/WX", "seen", 5)]);
}

#[test]
fn a_personal_message_shown_to_its_sender_is_seen_in_their_sent_area_and_not_marked_read() {
    let store = mailbox();
    show(&store, "W1AW/SENT/3", &reader("W1AW")).unwrap();
    assert_eq!(read_at(&store, 3), None);
    assert_eq!(rows(&store), [row("W1AW", "/W1AW/SENT", "seen", 3)]);
}

#[test]
fn a_personal_message_shown_to_a_sysop_it_is_not_for_is_seen_and_not_marked_read() {
    let store = mailbox();
    show(&store, "VK2DOT/1", &sysop("N7LEM")).unwrap();
    assert_eq!(read_at(&store, 4), None);
    assert_eq!(rows(&store), [row("N7LEM", "/VK2DOT", "seen", 4)]);
}

#[test]
fn a_message_the_user_may_not_read_is_neither_read_nor_seen_when_marked_shown() {
    let store = mailbox();
    show(&store, "VK2DOT/1", &reader("N7LEM")).unwrap();
    assert_eq!(read_at(&store, 4), None);
    assert_eq!(rows(&store), []);
}

#[test]
fn a_name_that_no_message_has_for_the_user_cannot_be_marked_shown() {
    let store = mailbox();
    for absent in ["WX/9", "W1AW/SENT/1"] {
        let refused = show(&store, absent, &reader("N7LEM")).unwrap_err();
        assert!(
            matches!(&refused, Error::Refused(Refusal::NoneAt(at)) if *at == name(absent)),
            "{refused:?}"
        );
    }
    assert_eq!(rows(&store), []);
}

#[test]
fn a_message_that_cannot_be_marked_seen_is_not_marked_read_either() {
    let store = mailbox();
    store.db.write(|tx| Ok::<_, StoreError>(tx.execute_batch("DROP TABLE sequences")?)).unwrap();
    let failed = show(&store, "N7LEM/1", &reader("N7LEM"));
    assert!(matches!(failed, Err(Error::Store(StoreError::Database(_)))), "{failed:?}");
    assert_eq!(read_at(&store, 3), None);
}

fn from_n7lem_to(to: &str) -> Handle {
    let store = test_store();
    store.create_message(new_message(Personal, "N7LEM", to, "Hello", NOW), "text").unwrap();
    store
}

#[test]
fn a_message_sent_is_seen_by_its_sender_in_the_addressees_area_and_in_their_sent_area() {
    let store = from_n7lem_to("K1ABC");
    store.mark_sent(message::Id(1), &who("N7LEM")).unwrap();
    assert_eq!(
        store.sequences(&who("N7LEM")).unwrap(),
        [sequence("K1ABC", Name::seen(), 1), sequence("N7LEM/SENT", Name::seen(), 1)]
    );
    assert_eq!(store.sequences(&who("K1ABC")).unwrap(), []);
}

#[test]
fn a_message_sent_to_oneself_is_seen_in_ones_sent_area_only() {
    let store = from_n7lem_to("N7LEM");
    store.mark_sent(message::Id(1), &who("N7LEM")).unwrap();
    assert_eq!(rows(&store), [row("N7LEM", "/N7LEM/SENT", "seen", 1)]);
}

#[test]
fn a_message_is_marked_sent_only_for_the_user_who_sent_it() {
    let store = from_n7lem_to("K1ABC");
    store.mark_sent(message::Id(1), &who("K1ABC")).unwrap();
    store.mark_sent(message::Id(9), &who("N7LEM")).unwrap();
    assert_eq!(rows(&store), []);
}

fn sent(call: &str) -> Selection {
    Selection::Area(message::Area::sent_by(&who(call)))
}

fn new_in(store: &Handle, area: Selection, scope: &Scope) -> Vec<u32> {
    picked(store, &Selection::And(Box::new(area), Box::new(Selection::New)), scope)
}

#[test]
fn a_mark_is_made_in_the_area_the_message_is_named_in_and_in_no_other() {
    let store = test_store();
    let n7lem = reader("N7LEM");
    let own = || Selection::Area(message::Area::of_user(&who("N7LEM")));
    let note = new_message(Personal, "N7LEM", "N7LEM", "Note", NOW);
    store.create_message(note, "text").unwrap();

    assert_eq!(mark(&store, &Name::seen(), &selected("SENT/1"), Add, &n7lem), 1);
    assert_eq!(rows(&store), [row("N7LEM", "/N7LEM/SENT", "seen", 1)]);
    assert_eq!(new_in(&store, sent("N7LEM"), &n7lem), [] as [u32; 0]);
    assert_eq!(new_in(&store, own(), &n7lem), [1]);
    assert_eq!(new(&store, &n7lem), [1], "it is listed in N7LEM's own area");

    assert_eq!(mark(&store, &Name::seen(), &selected("N7LEM/1"), Add, &n7lem), 1);
    assert_eq!(new_in(&store, own(), &n7lem), [] as [u32; 0]);
    assert_eq!(mark(&store, &Name::seen(), &selected("SENT/1"), Delete, &n7lem), 1);
    assert_eq!(rows(&store), [row("N7LEM", "/N7LEM", "seen", 1)]);
    assert_eq!(new_in(&store, sent("N7LEM"), &n7lem), [1]);
}

#[test]
fn a_sequence_has_a_message_in_the_area_it_is_listed_in() {
    let store = test_store();
    let n7lem = reader("N7LEM");
    let letter = new_message(Personal, "N7LEM", "K1ABC", "Hi", NOW);
    store.create_message(letter, "text").unwrap();
    mark(&store, &todo(), &selected("SENT/1"), Add, &n7lem);
    assert_eq!(members(&store, todo(), &n7lem), [] as [u32; 0]);
    let in_sent = Selection::And(Box::new(sent("N7LEM")), Box::new(Selection::Sequence(todo())));
    assert_eq!(picked(&store, &in_sent, &n7lem), [1]);
}

#[test]
fn a_number_an_area_does_not_have_marks_nothing() {
    let store = mailbox();
    assert_eq!(mark(&store, &todo(), &selected("SENT/1 WX/9"), Add, &reader("N7LEM")), 0);
    assert_eq!(rows(&store), []);
}

#[test]
fn a_user_marks_nothing_in_the_sent_area_of_another() {
    let store = mailbox();
    let theirs = selected("W1AW/SENT/1-9");
    assert_eq!(mark(&store, &todo(), &theirs, Add, &reader("N7LEM")), 0);
    assert_eq!(mark(&store, &todo(), &theirs, Add, &sysop("N7LEM")), 5);
}

#[test]
fn a_category_says_how_many_of_its_messages_are_new_to_the_user() {
    let store = mailbox();
    mark(&store, &Name::seen(), &selected("ALL/1 WX/2"), Add, &reader("N7LEM"));
    mark(&store, &todo(), &Selection::All, Add, &reader("N7LEM"));
    let new = |operator: Option<&str>| -> Vec<(String, usize, usize)> {
        let operator = operator.map(who);
        let categories = store.categories(operator.as_ref()).unwrap();
        categories.into_iter().map(|c| (c.name.to_string(), c.count, c.new)).collect()
    };
    let expected = |all, wx| vec![("ALL".to_owned(), 1, all), ("WX".to_owned(), 2, wx)];
    assert_eq!(new(Some("N7LEM")), expected(0, 1));
    assert_eq!(new(Some("VK2DOT")), expected(1, 2));
    assert_eq!(new(None), expected(1, 2), "nobody has seen anything");
}
