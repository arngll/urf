// SPDX-License-Identifier: ISC

use super::*;
use jiff::Timestamp;
use urf_mail::message;

fn at(secs: i64) -> Timestamp {
    Timestamp::from_second(secs).unwrap()
}

fn test_store() -> Handle {
    Handle::open(Path::new(":memory:"), &urf::station::testing::id("N7LEM")).unwrap()
}

fn make_message(to: &str, mt: message::Type) -> message::New {
    urf_mail::message::testing::new_message(
        mt,
        "N7LEM",
        to,
        "Test",
        Timestamp::constant(1_700_000_000, 0),
    )
}

#[test]
fn new_message_all_attrs_false() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    let h = store.get_header(id).unwrap().unwrap();
    assert!(!h.read());
    assert!(!h.killed);
    assert!(!h.held);
    assert!(!h.delivered);
    assert!(h.forwarded_at.is_none());
    assert_eq!(h.status(), message::Status::New);
}

#[test]
fn a_second_message_with_the_same_bid_is_refused_and_nothing_is_written() {
    let store = test_store();
    let mut header = make_message("WX", message::Type::Bulletin);
    header.bid = urf_mail::message::Bid::new("1_N7LEM");
    let first = store.create_message(header.clone(), "first").unwrap();

    let err = store.create_message(header, "second").unwrap_err();

    assert_eq!(err.to_string(), "duplicate BID: 1_N7LEM");
    assert!(matches!(err, Error::Refused(Refusal::DuplicateBid(bid)) if bid.as_str() == "1_N7LEM"));
    assert_eq!(store.message_count().unwrap(), 1);
    let mut again = make_message("WX", message::Type::Bulletin);
    again.bid = urf_mail::message::Bid::new("2_N7LEM");
    assert_eq!(store.create_message(again, "third").unwrap(), message::Id(first.0 + 1));
}

#[test]
fn mark_read_sets_read() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    store.mark_read(id, at(1000)).unwrap();
    let h = store.get_header(id).unwrap().unwrap();
    assert!(h.read());
    assert_eq!(h.read_at, Some(at(1000)));
    assert_eq!(h.status(), message::Status::Read);
}

#[test]
fn mark_delivered_sets_delivered() {
    let store = test_store();
    let id = store.create_message(make_message("VK2DOT", message::Type::Traffic), "nts").unwrap();
    store.mark_delivered(id).unwrap();
    let h = store.get_header(id).unwrap().unwrap();
    assert!(h.delivered);
    assert_eq!(h.status(), message::Status::Delivered);
}

#[test]
fn kill_sets_killed() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    store.kill_message(id).unwrap();
    let h = store.get_header(id).unwrap().unwrap();
    assert!(h.killed);
    assert_eq!(h.status(), message::Status::Killed);
}

#[test]
fn unkill_clears_killed() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    store.kill_message(id).unwrap();
    assert!(store.get_header(id).unwrap().unwrap().killed);
    store.unkill_message(id).unwrap();
    let h = store.get_header(id).unwrap().unwrap();
    assert!(!h.killed);
    assert_eq!(h.status(), message::Status::New);
}

#[test]
fn hold_and_unhold() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    store.hold_message(id).unwrap();
    assert!(store.get_header(id).unwrap().unwrap().held);
    assert_eq!(store.get_header(id).unwrap().unwrap().status(), message::Status::Held);
    store.unhold_message(id).unwrap();
    let h = store.get_header(id).unwrap().unwrap();
    assert!(!h.held);
}

#[test]
fn unhold_preserves_read() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    store.mark_read(id, at(1000)).unwrap();
    store.hold_message(id).unwrap();
    store.unhold_message(id).unwrap();
    let h = store.get_header(id).unwrap().unwrap();
    assert!(h.read(), "read should be preserved through hold/unhold");
    assert_eq!(h.status(), message::Status::Read);
}

#[test]
fn confirm_sent_sets_forwarded_at() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    let r = remote("W1AW");
    store.enqueue_for_remotes(id, vec![r], at(500)).unwrap();
    store.confirm_sent(id, &r, at(2000)).unwrap();
    let h = store.get_header(id).unwrap().unwrap();
    assert_eq!(h.forwarded_at, Some(at(2000)));
    assert_eq!(h.status(), message::Status::Forwarded);
}

#[test]
fn read_and_forwarded_both_tracked() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    let r = remote("W1AW");
    store.enqueue_for_remotes(id, vec![r], at(500)).unwrap();
    store.mark_read(id, at(1000)).unwrap();
    store.confirm_sent(id, &r, at(2000)).unwrap();
    let h = store.get_header(id).unwrap().unwrap();
    assert!(h.read());
    assert_eq!(h.forwarded_at, Some(at(2000)));
    // Forwarded has higher priority than Read.
    assert_eq!(h.status(), message::Status::Forwarded);
}

#[test]
fn killed_message_excluded_from_lists() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    store.kill_message(id).unwrap();
    let list =
        store.list_for_user(&urf::station::testing::who("VK2DOT"), message::Id(0), 100).unwrap();
    assert!(list.is_empty());
    assert_eq!(store.message_count().unwrap(), 0);
}

#[test]
fn an_older_store_keeps_its_read_messages_read_when_the_flag_column_goes() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("old.db");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE message_headers (\
                 id INTEGER PRIMARY KEY, msg_type TEXT NOT NULL, \
                 from_call TEXT NOT NULL, to_call TEXT NOT NULL, \
                 at_bbs TEXT NOT NULL DEFAULT '', bid TEXT NOT NULL DEFAULT '', \
                 subject TEXT NOT NULL DEFAULT '', body_length INTEGER NOT NULL DEFAULT 0, \
                 created TEXT NOT NULL, read_at TEXT, forwarded_at TEXT, \
                 read INTEGER NOT NULL DEFAULT 0, killed INTEGER NOT NULL DEFAULT 0, \
                 held INTEGER NOT NULL DEFAULT 0, delivered INTEGER NOT NULL DEFAULT 0);\n\
             INSERT INTO message_headers (id, msg_type, from_call, to_call, created, read) VALUES \
                 (1, 'P', 'W1AW', 'N7LEM', '2023-11-14T22:13:20Z', 1), \
                 (2, 'P', 'W1AW', 'N7LEM', '2023-11-14T22:13:20Z', 0);",
    )
    .unwrap();
    drop(conn);

    let store = Handle::open(&db_path, &urf::station::testing::id("N7LEM")).unwrap();
    assert_eq!(
        store.get_header(message::Id(1)).unwrap().unwrap().read_at,
        Some(Timestamp::constant(1_700_000_000, 0))
    );
    assert_eq!(store.get_header(message::Id(2)).unwrap().unwrap().read_at, None);
    assert_eq!(store.count_new_for(&urf::station::testing::who("N7LEM")).unwrap(), 1);
}

#[test]
fn count_new_for_counts_the_unread() {
    let store = test_store();
    let id1 = store.create_message(make_message("VK2DOT", message::Type::Personal), "a").unwrap();
    let _id2 = store.create_message(make_message("VK2DOT", message::Type::Personal), "b").unwrap();
    assert_eq!(store.count_new_for(&urf::station::testing::who("VK2DOT")).unwrap(), 2);
    store.mark_read(id1, at(1000)).unwrap();
    assert_eq!(store.count_new_for(&urf::station::testing::who("VK2DOT")).unwrap(), 1);
}

#[test]
fn corrupt_msg_type_returns_error() {
    // Use a file-backed store so we can corrupt via a second connection.
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("test.db");
    let store = Handle::open(&db_path, &urf::station::testing::id("N7LEM")).unwrap();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();

    // Corrupt via a second connection.
    let conn = Connection::open(&db_path).unwrap();
    conn.execute(
        "UPDATE message_headers SET msg_type = 'Z' WHERE id = ?1",
        params![i64::from(id.0)],
    )
    .unwrap();

    // get_header should return an error for corrupt data.
    assert_eq!(
        store.get_header(id).unwrap_err().to_string(),
        "database: Conversion error from type Text at index: 1, invalid message type: \"Z\""
    );
}

#[test]
fn a_body_that_a_store_holds_as_text_is_read_as_the_bytes_of_that_text() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("test.db");
    let store = Handle::open(&db_path, &urf::station::testing::id("N7LEM")).unwrap();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();

    let conn = Connection::open(&db_path).unwrap();
    conn.execute(
        "UPDATE message_bodies SET body = 'Gr\u{fc}\u{df}e' WHERE msg_id = ?1",
        params![i64::from(id.0)],
    )
    .unwrap();

    assert_eq!(store.read_body(id).unwrap(), "Gr\u{fc}\u{df}e");
}

#[test]
fn purge_killed_removes_messages() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    store.kill_message(id).unwrap();
    let (purged, _) = store.run_housekeeping(SignedDuration::from_hours(24), at(3000)).unwrap();
    assert_eq!(purged, vec![id]);
    // Message is gone entirely.
    assert!(store.get_header(id).unwrap().is_none());
}

#[test]
fn a_bid_older_than_the_cutoff_within_the_same_second_expires() {
    let store = test_store();
    let mut new = make_message("WX", message::Type::Bulletin);
    new.created = at(1_000);
    new.bid = message::Bid::new("WHOLE");
    store.create_message(new, "body").unwrap();
    let mut new = make_message("WX", message::Type::Bulletin);
    new.created = Timestamp::new(1_000, 200_000_000).unwrap();
    new.bid = message::Bid::new("FRACTION");
    store.create_message(new, "body").unwrap();

    let now = Timestamp::new(1_000, 500_000_000).unwrap();
    let (_, expired) = store.run_housekeeping(SignedDuration::ZERO, now).unwrap();

    assert_eq!(expired, 2);
    assert!(!store.has_bid(&message::Bid::new("WHOLE").unwrap()).unwrap());
    assert!(!store.has_bid(&message::Bid::new("FRACTION").unwrap()).unwrap());
}

#[test]
fn a_store_from_before_bids_were_recorded_knows_its_messages_bids_once_opened() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("messages.db");
    let store = Handle::open(&path, &urf::station::testing::id("N7LEM")).unwrap();
    let mut new = make_message("WX", message::Type::Bulletin);
    new.bid = message::Bid::new("OLDER");
    store.create_message(new, "body").unwrap();
    drop(store);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("DROP TABLE msg_bids; PRAGMA user_version = 0;").unwrap();
    drop(conn);

    let store = Handle::open(&path, &urf::station::testing::id("N7LEM")).unwrap();

    assert!(store.has_bid(&message::Bid::new("OLDER").unwrap()).unwrap());
}

#[test]
fn an_expired_bid_stays_expired_when_the_store_is_opened_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("messages.db");
    let store = Handle::open(&path, &urf::station::testing::id("N7LEM")).unwrap();
    let mut new = make_message("WX", message::Type::Bulletin);
    new.created = at(1_000);
    new.bid = message::Bid::new("STALE");
    store.create_message(new, "body").unwrap();
    store.run_housekeeping(SignedDuration::ZERO, at(2_000)).unwrap();

    let store = Handle::open(&path, &urf::station::testing::id("N7LEM")).unwrap();

    assert!(!store.has_bid(&message::Bid::new("STALE").unwrap()).unwrap());
}

#[test]
fn a_bid_newer_than_the_cutoff_within_the_same_second_stays() {
    let store = test_store();
    let mut new = make_message("WX", message::Type::Bulletin);
    new.created = Timestamp::new(1_000, 700_000_000).unwrap();
    new.bid = message::Bid::new("LATER");
    store.create_message(new, "body").unwrap();

    let (_, expired) = store.run_housekeeping(SignedDuration::ZERO, at(1_000)).unwrap();

    assert_eq!(expired, 0);
    assert!(store.has_bid(&message::Bid::new("LATER").unwrap()).unwrap());
}

// -- Send queue tests ---------------------------------------------------

fn remote(call: &str) -> station::Id {
    station::Id::parse(call).unwrap()
}

#[test]
fn enqueue_and_pending() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    let r1 = remote("W1AW");
    let r2 = remote("VK2DOT");
    store.enqueue_for_remotes(id, vec![r1, r2], at(500)).unwrap();
    let p1 = store.pending_for_remote(&r1).unwrap();
    let p2 = store.pending_for_remote(&r2).unwrap();
    assert_eq!(p1, vec![id]);
    assert_eq!(p2, vec![id]);
}

#[test]
fn what_is_pending_for_a_remote_is_in_message_order() {
    let store = test_store();
    let first =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "one").unwrap();
    let second =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "two").unwrap();
    let r1 = remote("W1AW");
    store.enqueue_for_remotes(second, vec![r1], at(500)).unwrap();
    store.enqueue_for_remotes(first, vec![r1], at(501)).unwrap();
    assert_eq!(store.pending_for_remote(&r1).unwrap(), vec![first, second]);
}

#[test]
fn confirm_sent_last_sets_forwarded_at() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    let r1 = remote("W1AW");
    let r2 = remote("VK2DOT");
    store.enqueue_for_remotes(id, vec![r1, r2], at(500)).unwrap();

    store.confirm_sent(id, &r1, at(2000)).unwrap();
    // Still has one pending — forwarded_at should be NULL.
    assert!(store.get_header(id).unwrap().unwrap().forwarded_at.is_none());

    store.confirm_sent(id, &r2, at(2000)).unwrap();
    let h = store.get_header(id).unwrap().unwrap();
    assert_eq!(h.forwarded_at, Some(at(2000)), "set once the last remote has it");
}

#[test]
fn confirm_sent_not_last_keeps_null() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    let r1 = remote("W1AW");
    let r2 = remote("VK2DOT");
    store.enqueue_for_remotes(id, vec![r1, r2], at(500)).unwrap();

    store.confirm_sent(id, &r1, at(2000)).unwrap();
    assert!(store.get_header(id).unwrap().unwrap().forwarded_at.is_none());
}

#[test]
fn confirm_sent_killed_no_forwarded_at() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    let r1 = remote("W1AW");
    store.enqueue_for_remotes(id, vec![r1], at(500)).unwrap();

    store.kill_message(id).unwrap();
    store.confirm_sent(id, &r1, at(2000)).unwrap();
    let h = store.get_header(id).unwrap().unwrap();
    assert!(h.forwarded_at.is_none(), "killed messages should not get forwarded_at");
}

#[test]
fn confirm_sent_delivered_no_forwarded_at() {
    let store = test_store();
    let id = store.create_message(make_message("VK2DOT", message::Type::Traffic), "nts").unwrap();
    let r1 = remote("W1AW");
    store.enqueue_for_remotes(id, vec![r1], at(500)).unwrap();

    store.mark_delivered(id).unwrap();
    store.confirm_sent(id, &r1, at(2000)).unwrap();
    let h = store.get_header(id).unwrap().unwrap();
    assert!(h.forwarded_at.is_none(), "delivered messages should not get forwarded_at");
}

#[test]
fn pending_excludes_killed() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    let r1 = remote("W1AW");
    store.enqueue_for_remotes(id, vec![r1], at(500)).unwrap();
    assert_eq!(store.pending_for_remote(&r1).unwrap(), vec![id]);

    store.kill_message(id).unwrap();
    assert!(store.pending_for_remote(&r1).unwrap().is_empty());
}

#[test]
fn pending_excludes_held() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    let r1 = remote("W1AW");
    store.enqueue_for_remotes(id, vec![r1], at(500)).unwrap();
    assert_eq!(store.pending_for_remote(&r1).unwrap(), vec![id]);

    store.hold_message(id).unwrap();
    assert!(store.pending_for_remote(&r1).unwrap().is_empty());
}

#[test]
fn pending_excludes_delivered() {
    let store = test_store();
    let id = store.create_message(make_message("VK2DOT", message::Type::Traffic), "nts").unwrap();
    let r1 = remote("W1AW");
    store.enqueue_for_remotes(id, vec![r1], at(500)).unwrap();
    assert_eq!(store.pending_for_remote(&r1).unwrap(), vec![id]);

    store.mark_delivered(id).unwrap();
    assert!(store.pending_for_remote(&r1).unwrap().is_empty());
}

#[test]
fn unkill_restores_pending() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    let r1 = remote("W1AW");
    store.enqueue_for_remotes(id, vec![r1], at(500)).unwrap();

    store.kill_message(id).unwrap();
    assert!(store.pending_for_remote(&r1).unwrap().is_empty());

    store.unkill_message(id).unwrap();
    assert_eq!(store.pending_for_remote(&r1).unwrap(), vec![id]);
}

#[test]
fn unhold_restores_pending() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    let r1 = remote("W1AW");
    store.enqueue_for_remotes(id, vec![r1], at(500)).unwrap();

    store.hold_message(id).unwrap();
    assert!(store.pending_for_remote(&r1).unwrap().is_empty());

    store.unhold_message(id).unwrap();
    assert_eq!(store.pending_for_remote(&r1).unwrap(), vec![id]);
}

#[test]
fn confirm_sent_idempotent() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    let r1 = remote("W1AW");
    store.enqueue_for_remotes(id, vec![r1], at(500)).unwrap();

    store.confirm_sent(id, &r1, at(2000)).unwrap();
    // Second confirm should not panic or error.
    store.confirm_sent(id, &r1, at(2000)).unwrap();
    let h = store.get_header(id).unwrap().unwrap();
    assert_eq!(h.forwarded_at, Some(at(2000)));
}

#[test]
fn read_does_not_affect_queue() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    let r1 = remote("W1AW");
    let r2 = remote("VK2DOT");
    store.enqueue_for_remotes(id, vec![r1, r2], at(500)).unwrap();

    store.mark_read(id, at(1000)).unwrap();

    assert_eq!(store.pending_for_remote(&r1).unwrap(), vec![id]);
    assert_eq!(store.pending_for_remote(&r2).unwrap(), vec![id]);
}

#[test]
fn purge_deletes_queue_entries() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    let r1 = remote("W1AW");
    store.enqueue_for_remotes(id, vec![r1], at(500)).unwrap();

    store.kill_message(id).unwrap();
    let (purged, _) = store.run_housekeeping(SignedDuration::from_hours(24), at(3000)).unwrap();
    assert_eq!(purged, vec![id]);

    // Message is gone entirely — no pending entries either.
    assert!(store.pending_for_remote(&r1).unwrap().is_empty());
    assert!(store.get_header(id).unwrap().is_none());
}

/// The D command marks a message as delivered (NTS traffic delivery
/// confirmation).  Verify the full cycle: create → mark_delivered →
/// delivered = true and status = Delivered.
#[test]
fn d_command_marks_delivered() {
    let store = test_store();
    let id = store.create_message(make_message("VK2DOT", message::Type::Traffic), "nts").unwrap();
    let h = store.get_header(id).unwrap().unwrap();
    assert!(!h.delivered);
    assert_eq!(h.status(), message::Status::New);

    store.mark_delivered(id).unwrap();
    let h = store.get_header(id).unwrap().unwrap();
    assert!(h.delivered);
    assert_eq!(h.status(), message::Status::Delivered);
    // Read state is independent — should still be false.
    assert!(!h.read());
}

/// Full lifecycle: create → route to 2 remotes → confirm both →
/// forwarded_at set → verify all attributes independent.
#[test]
fn full_lifecycle() {
    let store = test_store();
    let id =
        store.create_message(make_message("VK2DOT", message::Type::Personal), "hello").unwrap();
    let r1 = remote("W1AW");
    let r2 = remote("VK3XYZ");

    // Enqueue for two remotes.
    store.enqueue_for_remotes(id, vec![r1, r2], at(500)).unwrap();
    assert_eq!(store.pending_for_remote(&r1).unwrap(), vec![id]);
    assert_eq!(store.pending_for_remote(&r2).unwrap(), vec![id]);

    // Mark read (independent of queue).
    store.mark_read(id, at(1000)).unwrap();
    assert!(store.get_header(id).unwrap().unwrap().read());
    assert_eq!(store.pending_for_remote(&r1).unwrap(), vec![id], "read should not affect queue");

    // Confirm first remote — forwarded_at still NULL.
    store.confirm_sent(id, &r1, at(2000)).unwrap();
    assert!(store.get_header(id).unwrap().unwrap().forwarded_at.is_none());
    assert!(store.pending_for_remote(&r1).unwrap().is_empty());
    assert_eq!(store.pending_for_remote(&r2).unwrap(), vec![id]);

    // Confirm second remote — forwarded_at now set.
    store.confirm_sent(id, &r2, at(2000)).unwrap();
    let h = store.get_header(id).unwrap().unwrap();
    assert_eq!(h.forwarded_at, Some(at(2000)));
    assert!(h.read(), "read should still be true");
    assert!(!h.killed);
    assert!(!h.held);
    assert!(!h.delivered);
    assert_eq!(h.status(), message::Status::Forwarded);
}

#[test]
fn the_body_length_is_the_length_of_the_body_the_store_was_given() {
    let store = test_store();
    let header = make_message("VK2DOT", message::Type::Personal);
    let id = store.create_message(header, "hello").unwrap();
    assert_eq!(store.get_header(id).unwrap().unwrap().body_length, 5);
    let listed =
        store.list_for_user(&urf::station::testing::who("VK2DOT"), message::Id(0), 100).unwrap();
    assert_eq!(listed[0].header.body_length, 5);
}

#[test]
fn an_email_destination_is_stored_with_no_to_and_the_address_at() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("messages.db");
    let store = Handle::open(&path, &urf::station::testing::id("N7LEM")).unwrap();
    let mut header = make_message("", message::Type::Personal);
    header.dst = message::Destination::Email("John.Doe@Example.com".parse().unwrap());
    let id = store.create_message(header.clone(), "hi").unwrap();

    let db = Connection::open(&path).unwrap();
    let columns: (String, String) = db
        .query_row("SELECT to_call, at_bbs FROM message_headers", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!(columns, (String::new(), "John.Doe@Example.com".to_owned()));
    assert_eq!(store.get_header(id).unwrap().unwrap().dst, header.dst);
}

#[test]
fn a_row_with_an_address_in_to_or_at_reads_as_an_email_destination() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("messages.db");
    let store = Handle::open(&path, &urf::station::testing::id("N7LEM")).unwrap();
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "INSERT INTO message_headers (id, msg_type, from_call, to_call, at_bbs, bid, created) VALUES \
                 (1, 'P', 'W1AW', 'USER@EXAMPLE.COM', '', '1_N7LEM', '2023-11-14T22:13:20Z'), \
                 (2, 'P', 'W1AW', 'N7LEM', 'OPERATOR@EXAMPLE.NET', '2_N7LEM', '2023-11-14T22:13:20Z'), \
                 (3, 'P', 'W1AW', 'N7LEM', 'NOAM', '3_N7LEM', '2023-11-14T22:13:20Z');",
        )
        .unwrap();

    let dst = |id| store.get_header(message::Id(id)).unwrap().unwrap().dst.to_string();
    assert_eq!(
        [dst(1), dst(2), dst(3)],
        ["SMTP:USER@EXAMPLE.COM", "SMTP:OPERATOR@EXAMPLE.NET", "N7LEM"]
    );
    assert_eq!(
        store.get_header(message::Id(3)).unwrap().unwrap().dst,
        urf_mail::message::testing::station("N7LEM", "NOAM")
    );
}

#[test]
fn a_message_stored_without_a_bid_is_given_its_number_and_our_call_and_the_bid_is_known() {
    let store = test_store();
    let id = store.create_message(make_message("VK2DOT", message::Type::Personal), "a").unwrap();
    assert_eq!(store.get_header(id).unwrap().unwrap().bid.as_str(), "1_N7LEM");
    assert!(store.has_bid(&message::Bid::new("1_N7LEM").unwrap()).unwrap());
}

#[test]
fn a_message_without_a_bid_passes_over_the_numbers_whose_bids_are_known() {
    let store = test_store();
    let stored = |bid: Option<&str>| {
        let mut new = make_message("VK2DOT", message::Type::Personal);
        new.bid = bid.and_then(message::Bid::new);
        let id = store.create_message(new, "a").unwrap();
        (id.0, store.get_header(id).unwrap().unwrap().bid.as_str().to_owned())
    };
    assert_eq!(stored(Some("3_N7LEM")), (1, "3_N7LEM".to_owned()));
    assert_eq!(stored(Some("4_N7LEM")), (2, "4_N7LEM".to_owned()));
    assert_eq!(stored(None), (5, "5_N7LEM".to_owned()));
    assert_eq!(stored(None), (6, "6_N7LEM".to_owned()));
}

#[test]
fn messages_stored_together_are_all_stored() {
    let store = test_store();
    let new = |to| (make_message(to, message::Type::Bulletin), format!("to {to}"));

    let ids = store.create_messages(vec![new("WP"), new("WX")]).unwrap();

    assert_eq!(ids, [message::Id(1), message::Id(2)]);
    assert_eq!(store.read_body(message::Id(1)).unwrap(), "to WP");
    assert_eq!(store.read_body(message::Id(2)).unwrap(), "to WX");
}

#[test]
fn of_messages_stored_together_none_is_stored_when_one_is_refused() {
    let store = test_store();
    let new = |bid| {
        let mut new = make_message("WP", message::Type::Bulletin);
        new.bid = message::Bid::new(bid);
        (new, "a".to_owned())
    };

    let refused = store.create_messages(vec![new("ONE"), new("TWO"), new("ONE")]).unwrap_err();

    assert_eq!(refused.to_string(), "duplicate BID: ONE");
    assert_eq!(store.message_count().unwrap(), 0);
    assert_eq!(store.next_id().unwrap(), message::Id(1));
}

#[test]
fn expired_messages_are_killed_and_reported_though_the_next_numbers_bid_is_known() {
    let store = test_store();
    let mut partners = make_message("WX", message::Type::Bulletin);
    partners.bid = message::Bid::new("2_N7LEM");
    let expired = store.create_message(partners, "a").unwrap();
    let report = make_message("VK2DOT", message::Type::Personal);

    store.kill_and_report(vec![expired], vec![(report, "not delivered".to_owned())]).unwrap();

    assert!(store.get_header(expired).unwrap().unwrap().killed);
    let reported = store.get_header(message::Id(3)).unwrap().unwrap();
    assert_eq!(reported.bid.as_str(), "3_N7LEM");
    assert_eq!(store.read_body(reported.id).unwrap(), "not delivered");
}

#[test]
fn a_store_that_has_messages_without_bids_gives_each_one_when_it_opens() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("test.db");
    let store = Handle::open(&db_path, &urf::station::testing::id("N7LEM")).unwrap();
    let mut named = make_message("WX", message::Type::Bulletin);
    named.bid = message::Bid::new("5_W1AW");
    store.create_message(make_message("VK2DOT", message::Type::Personal), "a").unwrap();
    store.create_message(named, "b").unwrap();
    drop(store);
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "UPDATE message_headers SET bid = '' WHERE id = 1;\n\
         DELETE FROM msg_bids WHERE bid = '1_N7LEM';",
    )
    .unwrap();

    let store = Handle::open(&db_path, &urf::station::testing::id("N7LEM")).unwrap();
    let bid = |id| store.get_header(message::Id(id)).unwrap().unwrap().bid;
    assert_eq!((bid(1).as_str(), bid(2).as_str()), ("1_N7LEM", "5_W1AW"));
    assert!(store.has_bid(&message::Bid::new("1_N7LEM").unwrap()).unwrap());
    let without: i64 = conn
        .query_row("SELECT COUNT(*) FROM message_headers WHERE bid = ''", [], |row| row.get(0))
        .unwrap();
    assert_eq!(without, 0);
}

#[test]
fn a_store_whose_messages_have_bids_longer_than_twelve_octets_gives_each_a_new_one_when_it_opens() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("test.db");
    let store = Handle::open(&db_path, &urf::station::testing::id("N7LEM")).unwrap();
    drop(store);
    Connection::open(&db_path)
        .unwrap()
        .execute_batch(
            "INSERT INTO message_headers (id, msg_type, from_call, to_call, at_bbs, bid, created) VALUES \
                 (1, 'P', 'W1AW', 'N7LEM', '', 'N7LEM_DIDADIT_1', '2023-11-14T22:13:20Z'), \
                 (1234567, 'P', 'W1AW', 'N7LEM', '', '1234567_N7LEM', '2023-11-14T22:13:20Z');",
        )
        .unwrap();

    let store = Handle::open(&db_path, &urf::station::testing::id("N7LEM")).unwrap();
    let bid = |id| store.get_header(message::Id(id)).unwrap().unwrap().bid;
    assert_eq!((bid(1).as_str(), bid(1_234_567).as_str()), ("1_N7LEM", "BBS_5DJ29NFB"));
    assert!(store.has_bid(&bid(1)).unwrap());
    assert!(store.has_bid(&bid(1_234_567)).unwrap());
}

#[test]
fn a_stored_row_whose_bid_is_blank_is_refused_as_corrupt() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("test.db");
    let store = Handle::open(&db_path, &urf::station::testing::id("N7LEM")).unwrap();
    let id = store.create_message(make_message("VK2DOT", message::Type::Personal), "a").unwrap();
    Connection::open(&db_path)
        .unwrap()
        .execute_batch("UPDATE message_headers SET bid = '' WHERE id = 1")
        .unwrap();

    let err = store.get_header(id).unwrap_err();

    assert_eq!(
        err.to_string(),
        "database: Conversion error from type Text at index: 0, message 1 has no BID"
    );
}

#[test]
fn a_reroute_takes_back_what_was_routed_and_not_sent_and_leaves_the_rest() {
    let store = test_store();
    let old = station::Id::parse("N0OLD").unwrap();
    let create =
        || store.create_message(make_message("VK2DOT", message::Type::Personal), "a").unwrap();
    let (queued, sent, killed, delivered, never, local) =
        (create(), create(), create(), create(), create(), create());
    for id in [queued, sent, killed] {
        store.enqueue_and_mark_routed(id, vec![old], at(1000)).unwrap();
    }
    for id in [delivered, local] {
        store.enqueue_and_mark_routed(id, vec![], at(1000)).unwrap();
    }
    store.confirm_sent(sent, &old, at(2000)).unwrap();
    store.kill_message(killed).unwrap();
    store.mark_delivered(delivered).unwrap();

    assert_eq!(store.unroute_unsent().unwrap(), vec![queued, local]);
    assert_eq!(store.unrouted().unwrap(), vec![queued, never, local]);
    assert_eq!(store.pending_for_remote(&old).unwrap(), vec![]);
}

mod areas;

mod filing;

mod model;

mod queries;

mod sequences;
