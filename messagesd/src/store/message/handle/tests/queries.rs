// SPDX-License-Identifier: ISC

use super::*;
use message::Selection;
use messagesd_client::message::{Category, Requester, Scope};
use urf::station::testing::who;
use urf_mail::message::testing::{new_message, recipient, selected, sender};
use userd_client::auth::{Role, Roles};

const NOW: Timestamp = Timestamp::constant(1_700_000_000, 0);

fn days_ago(days: i64) -> Timestamp {
    NOW - SignedDuration::from_hours(24 * days)
}

fn new(
    msg_type: message::Type,
    from: &str,
    dst: message::Destination,
    created: Timestamp,
) -> message::New {
    message::New { dst, ..new_message(msg_type, from, "K1ABC", "", created) }
}

fn dst(to: &str, at: &str) -> message::Destination {
    urf_mail::message::testing::station(to, at)
}

fn email(address: &str) -> message::Destination {
    message::Destination::Email(address.parse().unwrap())
}

fn ids(entries: &[message::Entry]) -> Vec<u32> {
    entries.iter().map(|entry| entry.header.id.0).collect()
}

fn scope(sysop: bool, killed: bool) -> Scope {
    let roles = if sysop { Role::Sysop.into() } else { Roles::default() };
    Scope { requester: Requester::logged_in(who("N7LEM"), roles), killed }
}

fn boxed(which: Selection) -> Box<Selection> {
    Box::new(which)
}

fn mailbox() -> Handle {
    use message::Type::{Bulletin, Personal, Traffic};
    let store = test_store();
    let at_an_address = message::Destination::Station {
        to: recipient("N7LEM"),
        at: message::At::new("OPERATOR@EXAMPLE.NET"),
    };
    for message in [
        new(Personal, "W1AW", dst("N7LEM", ""), days_ago(40)),
        new(Personal, "N7LEM", dst("VK2DOT", ""), days_ago(10)),
        new(Personal, "W1AW", dst("VK2DOT", ""), days_ago(1)),
        new(Bulletin, "W1AW", dst("WX", "ALLUS"), days_ago(35)),
        new(Personal, "W1AW", dst("N7LEM", "GB7XYZ"), NOW),
        new(Personal, "W1AW", at_an_address, NOW),
        new(Traffic, "W1AW", dst("N7LEM", ""), NOW),
    ] {
        store.create_message(message, "").unwrap();
    }
    store.mark_read(message::Id(2), NOW).unwrap();
    store.kill_message(message::Id(7)).unwrap();
    store
}

#[test]
fn a_selection_is_answered_by_the_store_of_the_messages_the_reader_may_see() {
    let store = mailbox();
    let picked = |which: Selection| ids(&store.select(&which, &scope(false, false), NOW).unwrap());
    let since =
        |days| Selection::Since(days_ago(days).to_zoned_datetime(jiff::tz::TimeZone::UTC).date());

    assert_eq!(picked(Selection::All), [1, 2, 4, 5]);
    assert_eq!(picked(Selection::Mine), [1, 5]);
    assert_eq!(
        picked(Selection::And(boxed(Selection::Mine), boxed(Selection::OlderThan(30)))),
        [1]
    );
    assert_eq!(picked(Selection::New), [1, 2, 4, 5]);
    assert_eq!(picked(Selection::Bulletins(Some(recipient("wx")))), [4]);
    assert_eq!(picked(Selection::Bulletins(None)), [4]);
    assert_eq!(picked(Selection::At(message::At::new("gb7xyz").unwrap())), [5]);
    assert_eq!(picked(Selection::From(sender("n7lem"))), [2]);
    assert_eq!(picked(Selection::To(recipient("vk2dot"))), [2]);
    assert_eq!(picked(Selection::Kind(message::Type::Personal)), [1, 2, 5]);
    assert_eq!(picked(Selection::Status(message::Status::Read)), [2]);
    assert_eq!(picked(Selection::Status(message::Status::New)), [1, 4, 5]);
    assert_eq!(picked(selected("N7LEM/2 VK2DOT/2 N7LEM/1 N7LEM/9")), [1, 5]);
    assert_eq!(picked(Selection::Numbered(Vec::new())), Vec::<u32>::new());
    assert_eq!(
        picked(Selection::Listed(
            store.select(&selected("WX/1 VK2DOT/1"), &scope(true, false), NOW).unwrap()
        )),
        [2, 4]
    );
    assert_eq!(picked(since(10)), [2, 5]);
    assert_eq!(picked(Selection::Reversed(boxed(Selection::All))), [5, 4, 2, 1]);
    assert_eq!(picked(Selection::Last(2, boxed(Selection::All))), [4, 5]);
    assert_eq!(
        picked(Selection::Last(2, boxed(Selection::Reversed(boxed(Selection::All))))),
        [2, 1]
    );
    assert_eq!(
        picked(Selection::And(
            boxed(Selection::Reversed(boxed(Selection::All))),
            boxed(Selection::Not(boxed(Selection::Mine)))
        )),
        [4, 2]
    );
    assert_eq!(
        picked(Selection::Or(
            boxed(Selection::Last(1, boxed(Selection::Mine))),
            boxed(Selection::From(sender("N7LEM")))
        )),
        [2, 5]
    );
    assert_eq!(picked(Selection::Not(boxed(Selection::Kind(message::Type::Personal)))), [4]);
    assert_eq!(picked(Selection::Last(0, boxed(Selection::All))), Vec::<u32>::new());
}

#[test]
fn the_sysop_sees_every_message_and_one_at_an_address_is_an_email() {
    let store = mailbox();
    let picked = |which: Selection| ids(&store.select(&which, &scope(true, false), NOW).unwrap());
    assert_eq!(picked(Selection::All), [1, 2, 3, 4, 5, 6]);
    assert_eq!(picked(Selection::To(recipient("N7LEM"))), [1, 5]);
    assert_eq!(picked(Selection::Mine), [1, 5]);
    assert_eq!(
        picked(Selection::At(message::At::new("OPERATOR@EXAMPLE.NET").unwrap())),
        Vec::<u32>::new()
    );
    assert_eq!(
        store.get_header(message::Id(6)).unwrap().unwrap().dst,
        email("OPERATOR@EXAMPLE.NET"),
        "the store reads the message as it selects it"
    );
}

#[test]
fn a_killed_scope_selects_among_the_killed_messages_only() {
    let store = mailbox();
    let picked = |which: Selection| ids(&store.select(&which, &scope(true, true), NOW).unwrap());
    assert_eq!(picked(Selection::All), [7]);
    assert_eq!(picked(Selection::Status(message::Status::Killed)), [7]);
    assert_eq!(picked(Selection::Kind(message::Type::Traffic)), [7]);
    assert_eq!(picked(Selection::Kind(message::Type::Personal)), Vec::<u32>::new());
}

#[test]
fn traffic_is_selected_by_a_handler_and_by_no_other_user_not_its_sender_or_its_addressee() {
    use message::Type::{Bulletin, Personal, Traffic};
    let store = test_store();
    for (kind, to) in
        [(Traffic, "N7LEM"), (Personal, "N7LEM"), (Bulletin, "WX"), (Personal, "K1ABC")]
    {
        store.create_message(new(kind, "W1AW", dst(to, ""), NOW), "").unwrap();
    }
    let picked = |requester| {
        let scope = Scope { requester, killed: false };
        ids(&store.select(&Selection::All, &scope, NOW).unwrap())
    };
    assert_eq!(picked(Requester::User(who("N7LEM"))), [2, 3]);
    assert_eq!(picked(Requester::User(who("W1AW"))), [2, 3, 4]);
    assert_eq!(picked(Requester::Handler(who("KZ2X"))), [1, 3]);
    assert_eq!(picked(Requester::Handler(who("N7LEM"))), [1, 2, 3]);
    assert_eq!(picked(Requester::Sysop(who("KZ2X"))), [1, 2, 3, 4]);
    assert_eq!(picked(Requester::Anonymous), [3]);
}

#[test]
fn a_message_is_in_the_one_status_it_shows() {
    let store = test_store();
    for _ in 0..6 {
        store
            .create_message(new(message::Type::Traffic, "W1AW", dst("N7LEM", ""), NOW), "")
            .unwrap();
    }
    let partner = station::Id::try_from("W1AW").unwrap();
    for id in [2, 3, 4, 5] {
        store.mark_read(message::Id(id), NOW).unwrap();
    }
    for id in [3, 4] {
        store.enqueue_for_remotes(message::Id(id), vec![partner], NOW).unwrap();
        store.confirm_sent(message::Id(id), &partner, NOW).unwrap();
    }
    store.mark_done(message::Id(4)).unwrap();
    store.mark_done(message::Id(5)).unwrap();
    store.hold_message(message::Id(5)).unwrap();
    store.kill_message(message::Id(6)).unwrap();

    let picked = |status, killed| {
        ids(&store.select(&Selection::Status(status), &scope(true, killed), NOW).unwrap())
    };
    assert_eq!(picked(message::Status::New, false), [1]);
    assert_eq!(picked(message::Status::Read, false), [2]);
    assert_eq!(picked(message::Status::Forwarded, false), [3]);
    assert_eq!(picked(message::Status::Done, false), [4]);
    assert_eq!(picked(message::Status::Held, false), [5]);
    assert_eq!(picked(message::Status::Killed, true), [6]);
}

#[test]
fn older_is_strictly_before_the_cutoff_and_since_is_from_midnight() {
    let store = test_store();
    let midnight =
        jiff::civil::date(2023, 11, 14).to_zoned_datetime(jiff::tz::TimeZone::UTC).unwrap();
    let nanosecond = SignedDuration::from_nanos(1);
    for created in [
        days_ago(30),
        days_ago(30) - nanosecond,
        midnight.timestamp(),
        midnight.timestamp() - nanosecond,
    ] {
        store
            .create_message(new(message::Type::Bulletin, "W1AW", dst("WX", ""), created), "")
            .unwrap();
    }
    let picked = |which: Selection| ids(&store.select(&which, &scope(false, false), NOW).unwrap());
    assert_eq!(picked(Selection::OlderThan(30)), [2]);
    assert_eq!(picked(Selection::Since(midnight.date())), [3]);
    assert_eq!(picked(Selection::OlderThan(u32::MAX)), Vec::<u32>::new());
}

#[test]
fn a_category_is_a_live_bulletin_addressee_with_its_count_and_its_lowest_and_highest_number() {
    use message::Type::{Bulletin, Personal};
    let store = test_store();
    for message in [
        new(Bulletin, "W1AW", dst("WX", ""), NOW),
        new(Bulletin, "W1AW", dst("ALL", "WW"), NOW),
        new(Bulletin, "W1AW", dst("WX", "ALLUS"), NOW),
        new(Bulletin, "W1AW", email("news@example.com"), NOW),
        new(Bulletin, "W1AW", dst("DX", ""), NOW),
        new(Personal, "W1AW", dst("N7LEM", ""), NOW),
    ] {
        store.create_message(message, "").unwrap();
    }
    store.kill_message(message::Id(5)).unwrap();

    assert_eq!(
        store.categories(None).unwrap(),
        [
            Category {
                name: recipient("ALL"),
                count: 1,
                new: 1,
                low: message::Number::FIRST,
                high: message::Number::FIRST
            },
            Category {
                name: recipient("WX"),
                count: 2,
                new: 2,
                low: message::Number::FIRST,
                high: message::Number::new(2).unwrap()
            },
        ]
    );
}

#[test]
fn the_traffic_counts_each_live_message_by_kind_and_the_held_and_killed_apart() {
    use message::Type::{Bulletin, Personal, Traffic};
    let store = test_store();
    for message in [
        new(Personal, "W1AW", dst("N7LEM", ""), NOW),
        new(Personal, "W1AW", dst("KZ2X", ""), NOW),
        new(Bulletin, "W1AW", dst("WX", ""), NOW),
        new(Traffic, "W1AW", dst("10601", ""), NOW),
        new(Bulletin, "W1AW", dst("DX", ""), NOW),
    ] {
        store.create_message(message, "").unwrap();
    }
    store.kill_message(message::Id(5)).unwrap();
    store.hold_message(message::Id(2)).unwrap();

    assert_eq!(
        store.traffic().unwrap(),
        messagesd_client::message::Traffic {
            personal: 1,
            bulletins: 1,
            traffic: 1,
            held: 1,
            killed: 1
        }
    );
}

#[test]
fn the_bulletins_since_a_moment_are_the_live_ones_in_the_order_they_became_readable() {
    use message::Type::{Bulletin, Personal};
    let store = test_store();
    for message in [
        new(Bulletin, "W1AW", dst("WX", ""), days_ago(2)),
        new(Bulletin, "W1AW", dst("WX", ""), NOW),
        new(Bulletin, "W1AW", dst("DX", ""), NOW),
        new(Personal, "W1AW", dst("N7LEM", ""), NOW),
        message::New { held: true, ..new(Bulletin, "W1AW", dst("WX", ""), days_ago(3)) },
        new(Bulletin, "W1AW", dst("DX", ""), days_ago(1)),
        message::New { held: true, ..new(Bulletin, "W1AW", dst("WX", ""), NOW) },
    ] {
        store.create_message(message, "").unwrap();
    }
    store.kill_message(message::Id(3)).unwrap();
    store.unhold_message(message::Id(5), days_ago(1)).unwrap();
    let since = |at, after| {
        let listed = store.bulletins_since(at, message::Id(after)).unwrap();
        listed.iter().map(|header| header.id.0).collect::<Vec<_>>()
    };
    assert_eq!(since(days_ago(4), 0), [1, 5, 6, 2]);
    assert_eq!(since(days_ago(1), 0), [5, 6, 2]);
    assert_eq!(since(days_ago(1), 5), [6, 2]);
    assert_eq!(since(days_ago(1), 6), [2]);
    assert_eq!(since(NOW, 2), [] as [u32; 0]);
}

#[test]
fn a_search_finds_the_text_in_any_case_in_the_sender_addressee_bid_or_subject_newest_first() {
    let store = test_store();
    let subjected = |mut new: message::New, subject: &str| {
        new.subject = subject.into();
        new
    };
    let mut bulletin = subjected(new(message::Type::Bulletin, "W1AW", dst("WX", ""), NOW), "storm");
    bulletin.bid = message::Bid::new("WX1_W1AW");
    for message in [
        subjected(new(message::Type::Personal, "W1AW", dst("N7LEM", ""), NOW), "Field Day"),
        subjected(
            new(message::Type::Personal, "SMTP:john@example.com", dst("VK2DOT", ""), NOW),
            "hello",
        ),
        bulletin,
        subjected(new(message::Type::Personal, "W1AW", email("Op@Example.net"), NOW), "x"),
    ] {
        store.create_message(message, "").unwrap();
    }
    store.kill_message(message::Id(1)).unwrap();

    let found = |text: &str, skip, take| {
        let found = store.search(text, skip, take).unwrap();
        (found.total, ids(&found.entries))
    };
    assert_eq!(found("", 0, 50), (4, vec![4, 3, 2, 1]));
    assert_eq!(found("field", 0, 50), (1, vec![1]));
    assert_eq!(found("smtp:JOHN", 0, 50), (1, vec![2]));
    assert_eq!(found("wx1_", 0, 50), (1, vec![3]));
    assert_eq!(found("smtp:op@", 0, 50), (1, vec![4]));
    assert_eq!(found("vk2", 0, 50), (1, vec![2]));
    assert_eq!(found("w1aw", 0, 50), (3, vec![4, 3, 1]));
    assert_eq!(found("", 1, 2), (4, vec![3, 2]));
    assert_eq!(found("", 9, 2), (4, vec![]));
    assert_eq!(found("%", 0, 50), (0, vec![]));
    let named = |entry: &message::Entry| entry.name.to_string();
    assert_eq!(
        store.search("", 0, 50).unwrap().entries.iter().map(named).collect::<Vec<_>>(),
        ["/W1AW/SENT/3", "/WX/1", "/VK2DOT/1", "/N7LEM/1"]
    );
}

#[test]
fn what_awaits_email_is_unforwarded_live_mail_to_an_address_or_to_the_relay() {
    let store = test_store();
    for dst in [
        email("op@example.net"),
        dst("N7LEM", "GB7XYZ"),
        dst("N7LEM", ""),
        email("op@example.net"),
        email("op@example.net"),
        email("op@example.net"),
    ] {
        store.create_message(new(message::Type::Personal, "W1AW", dst, NOW), "").unwrap();
    }
    let partner = station::Id::try_from("W1AW").unwrap();
    store.kill_message(message::Id(4)).unwrap();
    store.hold_message(message::Id(5)).unwrap();
    store.enqueue_for_remotes(message::Id(6), vec![partner], NOW).unwrap();
    store.confirm_sent(message::Id(6), &partner, NOW).unwrap();

    let awaiting = |relay: Option<&str>| -> Vec<message::Id> {
        store.unforwarded_email(relay.and_then(message::At::new).as_ref()).unwrap()
    };
    assert_eq!(awaiting(None), [message::Id(1)]);
    assert_eq!(awaiting(Some("gb7xyz")), [message::Id(1), message::Id(2)]);
    assert_eq!(awaiting(Some("W1AW")), [message::Id(1)]);
}
