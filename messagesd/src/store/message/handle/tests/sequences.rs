// SPDX-License-Identifier: ISC

use super::*;
use message::Selection;
use message::Type::{Bulletin, Personal};
use message::sequence::Name;
use messagesd_client::message::SequenceMark::{Add, Delete};
use messagesd_client::message::{Scope, Sequence, SequenceMark};
use urf::types::message::testing::{NOW, new_message};
use urf::types::station::testing::who;

fn reader(call: &str) -> Scope {
    Scope { operator: who(call), sysop: false, now: NOW, killed: false }
}

fn sysop(call: &str) -> Scope {
    Scope { sysop: true, ..reader(call) }
}

fn numbered(ids: &[u32]) -> Selection {
    Selection::Ids(ids.iter().copied().map(message::Id).collect())
}

fn category(name: &str) -> Selection {
    Selection::Bulletins(Some(name.into()))
}

fn picked(store: &Handle, which: &Selection, scope: &Scope) -> Vec<u32> {
    store.select(which, scope).unwrap().iter().map(|h| h.id.0).collect()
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
    store.mark_sequence(name, which, mark, scope).unwrap()
}

fn new(store: &Handle, scope: &Scope) -> Vec<u32> {
    picked(store, &Selection::New, scope)
}

fn members(store: &Handle, name: Name, scope: &Scope) -> Vec<u32> {
    picked(store, &Selection::Sequence(name), scope)
}

fn sequence(area: &str, name: Name, members: usize) -> Sequence {
    Sequence { area: area.into(), name, members }
}

fn rows(store: &Handle) -> Vec<(String, String, String, u32)> {
    store
        .db
        .read(|conn| {
            conn.prepare_cached(
                "SELECT operator, area, name, msg_id FROM sequences ORDER BY operator, name, msg_id",
            )?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
            .collect::<rusqlite::Result<_>>()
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
            row("N7LEM", "WX", "seen", 1),
            row("N7LEM", "ALL", "seen", 2),
            row("N7LEM", "N7LEM", "seen", 3),
            row("N7LEM", "WX", "seen", 5),
        ]
    );
}

#[test]
fn a_message_already_in_a_sequence_is_not_added_again() {
    let store = mailbox();
    let n7lem = reader("N7LEM");
    assert_eq!(mark(&store, &todo(), &numbered(&[1, 2]), Add, &n7lem), 2);
    assert_eq!(mark(&store, &todo(), &numbered(&[1, 2]), Add, &n7lem), 0);
    assert_eq!(mark(&store, &todo(), &numbered(&[2, 3]), Add, &n7lem), 1);
    assert_eq!(members(&store, todo(), &n7lem), [1, 2, 3]);
}

#[test]
fn a_sequence_is_gone_when_its_last_member_is_taken_out() {
    let store = mailbox();
    let n7lem = reader("N7LEM");
    mark(&store, &todo(), &numbered(&[1, 2]), Add, &n7lem);
    assert_eq!(mark(&store, &todo(), &numbered(&[2, 3]), Delete, &n7lem), 1);
    assert_eq!(members(&store, todo(), &n7lem), [1]);
    assert_eq!(mark(&store, &todo(), &Selection::Sequence(todo()), Delete, &n7lem), 1);
    assert_eq!(store.sequences(&who("N7LEM")).unwrap(), []);
}

#[test]
fn a_message_taken_out_of_seen_is_new_again() {
    let store = mailbox();
    let n7lem = reader("N7LEM");
    mark(&store, &Name::seen(), &Selection::All, Add, &n7lem);
    assert_eq!(mark(&store, &Name::seen(), &numbered(&[3]), Delete, &n7lem), 1);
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
    let theirs = numbered(&[4]);
    assert_eq!(mark(&store, &todo(), &theirs, Add, &reader("N7LEM")), 0);
    assert_eq!(mark(&store, &todo(), &theirs, Add, &sysop("N7LEM")), 1);
    assert_eq!(mark(&store, &todo(), &theirs, Add, &reader("VK2DOT")), 1);
}

#[test]
fn a_message_held_or_killed_and_then_restored_is_new() {
    let store = mailbox();
    store.hold_message(message::Id(1)).unwrap();
    store.kill_message(message::Id(2)).unwrap();
    store.unhold_message(message::Id(1)).unwrap();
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
    mark(&store, &todo(), &numbered(&[1]), Add, &reader("VK2DOT"));
    store.kill_message(message::Id(1)).unwrap();

    let (purged, _) = store.run_housekeeping(SignedDuration::from_hours(24), NOW).unwrap();

    assert_eq!(purged, [message::Id(1)]);
    assert_eq!(rows(&store), [row("N7LEM", "WX", "seen", 5)]);
}

#[test]
fn the_sequences_are_listed_by_area_and_then_by_name_with_their_members() {
    let store = mailbox();
    let n7lem = reader("N7LEM");
    mark(&store, &todo(), &Selection::All, Add, &n7lem);
    mark(&store, &Name::seen(), &numbered(&[1, 3]), Add, &n7lem);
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

#[test]
fn a_category_says_how_many_of_its_messages_are_new_to_the_user() {
    let store = mailbox();
    mark(&store, &Name::seen(), &numbered(&[2, 5]), Add, &reader("N7LEM"));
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
