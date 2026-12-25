// SPDX-License-Identifier: ISC

use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use messages_api::v1;
use messagesd_client::wire;
use messagesd_client::{LARGEST, message as store};
use store::Requester;
use tonic::{Code, Request, Status};
use urf::store::StoreError;
use urf::types::fwd_history::{DestinationHistory, Outcome, PartnerStats};
use urf::types::message::sequence::Name;
use urf::types::message::testing::{area, name, new_message, selected};
use urf::types::message::{self, Selection};
use urf::types::station;
use urf::types::station::testing::who;

use crate::test_util::{Served, served};

mod forward;
mod listings;
mod requester;

const NOW: Timestamp = Timestamp::constant(1_700_000_000, 250_000_000);

fn note(to: &str, subject: &str) -> message::New {
    new_message(message::Type::Personal, "N7LEM", to, subject, NOW)
}

fn partner(call: &str) -> station::Id {
    station::Id::parse(call).unwrap()
}

fn ids(entries: &[message::Entry]) -> Vec<u32> {
    entries.iter().map(|entry| entry.header.id.0).collect()
}

fn header_ids(headers: &[message::Header]) -> Vec<u32> {
    headers.iter().map(|header| header.id.0).collect()
}

#[test]
fn a_message_created_through_the_client_is_read_back_whole() {
    let Served { client, .. } = served();
    let data = vec![0u8, 1, 0xff];
    let descriptor = message::Attachment {
        name: "map.gif".into(),
        content_type: "image/gif".into(),
        size: data.len(),
    };
    let new = message::New {
        dst: urf::types::message::testing::station("VK2DOT", "NOAM"),
        bid: message::Bid::new("77_KZ2X"),
        attachments: vec![descriptor.clone()],
        held: true,
        ..note("VK2DOT", "Lunch")
    };

    let id = client
        .messages
        .create_message_with_attachments(new, "noon, caf\u{e9}\n", std::slice::from_ref(&data))
        .unwrap();

    assert_eq!(id, message::Id(1));
    let names = client.messages.places(id).unwrap();
    assert_eq!(names, [name("VK2DOT/1"), name("N7LEM/SENT/1")]);
    for name in names {
        assert_eq!(
            client.messages.get_named(&name, Requester::Station).unwrap(),
            client.messages.get_header(id, Requester::Station).unwrap(),
            "{name}"
        );
    }
    assert_eq!(
        client.messages.get_header(id, Requester::Station).unwrap(),
        Some(message::Header {
            id,
            msg_type: message::Type::Personal,
            from: "N7LEM".into(),
            dst: urf::types::message::testing::station("VK2DOT", "NOAM"),
            bid: message::Bid::new("77_KZ2X").unwrap(),
            subject: "Lunch".into(),
            body_length: 12,
            created: NOW,
            read_at: None,
            forwarded_at: None,
            attachments: vec![descriptor],
            killed: false,
            held: true,
            delivered: false,
        })
    );
    assert_eq!(client.messages.read_body(id, Requester::Station).unwrap(), "noon, caf\u{e9}\n");
    assert_eq!(client.messages.read_attachment(id, 0, Requester::Station).unwrap(), data);
}

#[test]
fn a_message_to_and_from_internet_addresses_keeps_them() {
    let Served { client, .. } = served();
    let dst = message::Destination::Email("ann@example.org".parse().unwrap());
    let from = message::Originator::from("SMTP:dan@example.net");
    let new = message::New { from: from.clone(), dst: dst.clone(), ..note("", "Lunch") };
    let id = client.messages.create_message(new, "noon").unwrap();
    let header = client.messages.get_header(id, Requester::Station).unwrap().unwrap();
    assert_eq!((header.from, header.dst), (from, dst));
    assert_eq!(client.messages.unforwarded_email(None).unwrap(), [id]);
}

#[test]
fn each_mark_is_seen_in_the_header() {
    let Served { client, .. } = served();
    let messages = &client.messages;
    let id = messages.create_message(note("VK2DOT", "Lunch"), "noon").unwrap();
    let header = || messages.get_header(id, Requester::Station).unwrap().unwrap();

    messages.hold_message(id, Requester::Station).unwrap();
    assert!(header().held);
    messages.unhold_message(id, Requester::Station).unwrap();
    assert!(!header().held);
    messages.mark_read(id, NOW, Requester::Station).unwrap();
    assert_eq!(header().read_at, Some(NOW));
    messages.mark_unread(id, Requester::Station).unwrap();
    assert_eq!(header().read_at, None);
    messages.kill_message(id, Requester::Station).unwrap();
    assert!(header().killed);
    messages.unkill_message(id, Requester::Station).unwrap();
    assert!(!header().killed);
    messages.mark_delivered(id, Requester::Station).unwrap();
    assert!(header().delivered);
    messages.kill_by_ids(&[id], Requester::Station).unwrap();
    assert!(header().killed);
}

#[test]
fn each_listing_returns_the_messages_it_names_and_no_others() {
    let Served { client, .. } = served();
    let messages = &client.messages;
    let create = |msg_type, to: &str, created| {
        messages.create_message(new_message(msg_type, "W1AW", to, "Test", created), "text").unwrap()
    };
    let old = Timestamp::constant(1_600_000_000, 0);
    create(message::Type::Personal, "VK2DOT", NOW);
    create(message::Type::Personal, "VK2DOT", NOW);
    create(message::Type::Personal, "N7LEM", NOW);
    create(message::Type::Bulletin, "WX", old);
    create(message::Type::Bulletin, "WX", NOW);
    let held = create(message::Type::Bulletin, "NEWS", NOW);
    messages.hold_message(held, Requester::Station).unwrap();

    let vk2dot = who("VK2DOT");
    let none = message::Id(0);
    assert_eq!(ids(&messages.list_for_user(&vk2dot, none, 100).unwrap()), [1, 2]);
    assert_eq!(ids(&messages.list_for_user(&vk2dot, none, 1).unwrap()), [1]);
    assert_eq!(ids(&messages.list_for_user(&vk2dot, message::Id(1), 100).unwrap()), [2]);
    assert_eq!(ids(&messages.list_bulletins("WX", none, 100).unwrap()), [4, 5]);
    assert_eq!(ids(&messages.list_bulletins("WX", message::Id(4), 100).unwrap()), [5]);
    assert_eq!(header_ids(&messages.bulletins_since(none).unwrap()), [4, 5]);
    assert_eq!(header_ids(&messages.bulletins_created_since(NOW).unwrap()), [5, 6]);
    assert_eq!(header_ids(&messages.all_headers().unwrap()), [1, 2, 3, 4, 5, 6]);
    let w1aw = who("W1AW");
    assert_eq!(ids(&messages.list_sent(&w1aw, none, 100).unwrap()), [1, 2, 3, 4, 5, 6]);
    assert_eq!(ids(&messages.list_sent(&w1aw, message::Id(4), 1).unwrap()), [5]);
    assert_eq!(ids(&messages.list_sent(&vk2dot, none, 100).unwrap()), [] as [u32; 0]);
    let keep_most = store::Lifetimes {
        personal: old,
        traffic: old,
        bulletin: old,
        bulletin_from: Vec::new(),
        bulletin_to: vec![("WX".into(), NOW)],
        bulletin_at: Vec::new(),
        future: NOW,
    };
    assert_eq!(ids(&messages.expired(&keep_most).unwrap()), [4]);
}

#[test]
fn a_selection_is_made_within_its_scope() {
    let Served { client, .. } = served();
    let messages = &client.messages;
    for to in ["VK2DOT", "KZ2X", "VK2DOT"] {
        messages.create_message(note(to, "Test"), "text").unwrap();
    }
    let scope = store::Scope { requester: Requester::User(who("VK2DOT")), killed: false };
    let newest_first = Selection::Reversed(Box::new(Selection::All));
    assert_eq!(ids(&messages.select(&newest_first, &scope).unwrap()), [3, 1]);
    let named = |which: Selection, scope: &store::Scope| -> Vec<message::Name> {
        messages.select(&which, scope).unwrap().into_iter().map(|entry| entry.name).collect()
    };
    assert_eq!(named(Selection::All, &scope), [name("VK2DOT/1"), name("VK2DOT/2")]);
    let sysop = store::Scope { requester: Requester::Sysop(who("VK2DOT")), killed: false };
    assert_eq!(
        named(Selection::Area(area("N7LEM/SENT")), &sysop),
        ["N7LEM/SENT/1", "N7LEM/SENT/2", "N7LEM/SENT/3"].map(name)
    );
    assert_eq!(ids(&messages.select(&newest_first, &sysop).unwrap()), [3, 2, 1]);
}

#[test]
fn messages_marked_through_the_client_are_selected_counted_and_listed() {
    use store::{Sequence, SequenceMark};
    let Served { client, .. } = served();
    let messages = &client.messages;
    for to in ["WX", "WX", "ALL"] {
        messages
            .create_message(new_message(message::Type::Bulletin, "W1AW", to, "Test", NOW), "text")
            .unwrap();
    }
    let scope = store::Scope { requester: Requester::User(who("VK2DOT")), killed: false };
    let picked = |which: Selection| ids(&messages.select(&which, &scope).unwrap());
    let second = selected("WX/2");
    let mark = |name: &Name, which: &Selection, mark: SequenceMark| {
        messages.mark_sequence(name, which, mark, &scope).unwrap()
    };
    let todo: Name = "todo".parse().unwrap();

    assert_eq!(mark(&Name::seen(), &Selection::All, SequenceMark::Add), 3);
    assert_eq!(mark(&Name::seen(), &second, SequenceMark::Delete), 1);
    assert_eq!(mark(&todo, &second, SequenceMark::Add), 1);
    assert_eq!(picked(Selection::Sequence(Name::seen())), [1, 3]);
    assert_eq!(picked(Selection::Sequence(todo.clone())), [2]);
    assert_eq!(picked(Selection::New), [2]);
    assert_eq!(
        messages.sequences(&who("VK2DOT")).unwrap(),
        [
            Sequence { area: area("ALL"), name: Name::seen(), members: 1 },
            Sequence { area: area("WX"), name: Name::seen(), members: 1 },
            Sequence { area: area("WX"), name: todo, members: 1 },
        ]
    );
    assert_eq!(messages.sequences(&who("KZ2X")).unwrap(), []);
    let new = |operator: Option<&station::Callsign>| -> Vec<usize> {
        messages.categories(operator).unwrap().iter().map(|c| c.new).collect()
    };
    assert_eq!(new(Some(&who("VK2DOT"))), [0, 1]);
    assert_eq!(new(Some(&who("KZ2X"))), [1, 2]);
    assert_eq!(new(None), [1, 2]);
}

#[test]
fn the_counts_and_the_categories_are_the_stores() {
    let Served { client, .. } = served();
    let messages = &client.messages;
    let create = |msg_type, to: &str| {
        messages.create_message(new_message(msg_type, "W1AW", to, "Test", NOW), "text").unwrap()
    };
    create(message::Type::Personal, "VK2DOT");
    create(message::Type::Personal, "KZ2X");
    create(message::Type::Bulletin, "WX");
    create(message::Type::Bulletin, "WX");
    create(message::Type::Traffic, "10601");
    let killed = create(message::Type::Personal, "VK2DOT");
    messages.kill_message(killed, Requester::Station).unwrap();

    assert_eq!(messages.count_new_for(&who("VK2DOT")).unwrap(), 1);
    assert_eq!(messages.who_has_unread().unwrap(), ["KZ2X", "VK2DOT"]);
    assert_eq!(messages.message_count().unwrap(), 5);
    assert_eq!(
        messages.traffic().unwrap(),
        store::Traffic { personal: 2, bulletins: 2, traffic: 1, held: 0, killed: 1 }
    );
    assert_eq!(
        messages.categories(None).unwrap(),
        [store::Category {
            name: "WX".into(),
            count: 2,
            new: 2,
            low: message::Number::FIRST,
            high: message::Number::new(2).unwrap()
        }]
    );
    let found = messages.search("vk2", 1, 1).unwrap();
    assert_eq!((found.total, ids(&found.entries)), (2, vec![1]));
    assert_eq!(found.entries[0].name, name("VK2DOT/1"));
}

#[test]
fn a_message_waits_for_a_partner_until_it_is_sent() {
    let Served { client, stores } = served();
    let messages = &client.messages;
    let id = messages.create_message(note("VK2DOT", "Test"), "text").unwrap();
    let w1aw = partner("W1AW");
    assert_eq!(messages.unrouted().unwrap(), [id]);

    messages.enqueue_and_mark_routed(id, &[w1aw], NOW).unwrap();
    assert_eq!(messages.unrouted().unwrap(), []);
    assert_eq!(messages.queued().unwrap(), std::collections::HashSet::from([id]));
    assert_eq!(messages.pending_for_remote(&w1aw).unwrap(), [id]);

    assert_eq!(messages.unroute_unsent().unwrap(), [id]);
    assert_eq!(messages.pending_for_remote(&w1aw).unwrap(), []);
    assert_eq!(messages.unrouted().unwrap(), [id]);

    messages.enqueue_for_remotes(id, &[w1aw], NOW).unwrap();
    assert_eq!(messages.unrouted().unwrap(), [id]);
    stores.messages.confirm_sent(id, &w1aw, NOW).unwrap();
    assert_eq!(messages.pending_for_remote(&w1aw).unwrap(), []);
    assert_eq!(
        messages.get_header(id, Requester::Station).unwrap().unwrap().forwarded_at,
        Some(NOW)
    );
}

#[test]
fn housekeeping_purges_the_killed_and_forgets_old_bids() {
    let Served { client, .. } = served();
    let messages = &client.messages;
    let id = messages.create_message(note("VK2DOT", "Test"), "text").unwrap();
    let bid = message::Bid::assigned(id, &urf::types::station::testing::id("N7LEM"));
    assert!(messages.has_bid(&bid).unwrap());
    messages.kill_message(id, Requester::Station).unwrap();
    let later = NOW + SignedDuration::from_hours(1);
    assert_eq!(
        messages.run_housekeeping(SignedDuration::from_mins(30), later).unwrap(),
        (vec![id], 1)
    );
    assert_eq!(messages.get_header(id, Requester::Station).unwrap(), None);
    assert!(!messages.has_bid(&bid).unwrap());
}

#[test]
fn the_history_chooses_the_partner_that_has_delivered() {
    let Served { client, .. } = served();
    let hadr = &client.hadr;
    let w1aw = partner("W1AW");
    let delivered = Outcome::Delivered { rtt: Duration::from_millis(100), bytes: 40 };
    hadr.record_fwd("WW", &w1aw, delivered, NOW).unwrap();
    let hour = Duration::from_secs(3600);
    assert_eq!(hadr.select_partner("WW", NOW, hour).unwrap(), None);
    hadr.record_fwd("WW", &w1aw, delivered, NOW).unwrap();
    hadr.record_fwd("WW", &w1aw, Outcome::Failed { rtt: Duration::from_millis(100) }, NOW).unwrap();
    hadr.update_hops("WW", &w1aw, 2).unwrap();
    assert_eq!(hadr.select_partner("WW", NOW, hour).unwrap(), Some(w1aw));
    assert_eq!(
        hadr.destinations().unwrap(),
        [DestinationHistory {
            dst: "WW".into(),
            partners: vec![PartnerStats {
                id: w1aw,
                avg_rtt: Duration::from_millis(100),
                success_count: 2,
                fail_count: 1,
                total_bytes: 80,
                hops: 2,
            }],
            selected_partner: Some(w1aw),
        }]
    );
    hadr.discard_stale(NOW + SignedDuration::from_hours(2), SignedDuration::from_hours(1)).unwrap();
    assert_eq!(hadr.destinations().unwrap(), []);
}

#[test]
fn what_the_store_refuses_the_client_reports_as_the_store_does() {
    let Served { client, .. } = served();
    let messages = &client.messages;
    let nine = message::Id(9);
    assert_eq!(
        messages.kill_message(nine, Requester::Station).unwrap(),
        store::KillResult::NotFound
    );
    assert!(
        matches!(messages.read_body(nine, Requester::Station), Err(StoreError::NotFound(id)) if id == nine)
    );

    let new = message::New { bid: message::Bid::new("SAME"), ..note("VK2DOT", "Test") };
    let id = messages.create_message(new.clone(), "text").unwrap();
    assert!(matches!(
        messages.create_message(new, "text"),
        Err(StoreError::DuplicateBid(bid)) if bid.as_str() == "SAME"
    ));
    assert!(matches!(
        messages.read_attachment(id, 3, Requester::Station),
        Err(StoreError::NoAttachment { id: message::Id(1), index: 3 })
    ));
    assert!(matches!(
        messages.set_next_id(id),
        Err(StoreError::NextIdTaken { wanted: message::Id(1), max: message::Id(1) })
    ));
    messages.set_next_id(message::Id(40)).unwrap();
    assert_eq!(messages.next_id().unwrap(), message::Id(40));
}

#[test]
fn a_store_that_fails_is_an_error_that_names_the_service() {
    let Served { client, stores } = served();
    stores.messages.forget_bids_for_tests().unwrap();
    let bid = message::Bid::new("SAME").unwrap();
    assert_eq!(
        client.messages.has_bid(&bid).unwrap_err().to_string(),
        "messagesd: database: no such table: msg_bids"
    );
}

#[test]
fn a_message_of_the_largest_size_passes_and_a_larger_one_is_refused() {
    let Served { client, .. } = served();
    let messages = &client.messages;
    let mut body = "a".repeat(LARGEST);
    let id = messages.create_message(note("VK2DOT", "Largest"), &body).unwrap();
    assert!(messages.read_body(id, Requester::Station).unwrap() == body);

    let data = vec![7u8; LARGEST];
    let new = message::New {
        attachments: vec![message::Attachment {
            name: "all.bin".into(),
            content_type: "application/octet-stream".into(),
            size: data.len(),
        }],
        ..note("VK2DOT", "Attached")
    };
    let id =
        messages.create_message_with_attachments(new, "", std::slice::from_ref(&data)).unwrap();
    assert!(messages.read_attachment(id, 0, Requester::Station).unwrap() == data);

    body.push('a');
    assert_eq!(
        messages.create_message(note("VK2DOT", "Larger"), &body).unwrap_err().to_string(),
        "a message of 67108865 bytes is larger than the 67108864 a message may be"
    );
    assert_eq!(messages.message_count().unwrap(), 2);
}

struct Raw {
    runtime: tokio::runtime::Runtime,
    channel: tonic::transport::Channel,
}

fn raw() -> Raw {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let socket = crate::test_util::socket();
    let channel = runtime.block_on(async {
        socket.set_nonblocking(true).unwrap();
        urf::dial::over(tokio::net::UnixStream::from_std(socket).unwrap())
    });
    Raw { runtime, channel }
}

fn refused<T: std::fmt::Debug>(reply: Result<T, Status>) -> String {
    let status = reply.unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument, "{status:?}");
    status.message().to_owned()
}

fn wire_note() -> v1::CreateRequest {
    wire::create(note("VK2DOT", "Lunch"), "noon", &[])
}

#[test]
fn a_malformed_message_is_refused_with_the_field_at_fault() {
    let Raw { runtime, channel } = raw();
    let mut messages = v1::messages_client::MessagesClient::new(channel);
    let cases: [(v1::CreateRequest, &str); 6] = [
        (v1::CreateRequest { r#type: 0, ..wire_note() }, "type: is absent"),
        (v1::CreateRequest { r#type: 9, ..wire_note() }, "type: is absent"),
        (v1::CreateRequest { dst: None, ..wire_note() }, "dst: is absent"),
        (
            v1::CreateRequest {
                dst: Some(v1::Destination {
                    destination: Some(v1::destination::Destination::Email("nobody".into())),
                }),
                ..wire_note()
            },
            "dst.email: \"nobody\" is not an Internet address",
        ),
        (
            v1::CreateRequest { bid: Some("much too long a BID".into()), ..wire_note() },
            "bid: \"much too long a BID\" is not a BID",
        ),
        (v1::CreateRequest { created: None, ..wire_note() }, "created: is absent"),
    ];
    for (request, why) in cases {
        let reply = runtime.block_on(messages.create(Request::new(request)));
        assert_eq!(refused(reply), why);
    }
}

#[test]
fn a_malformed_request_about_messages_is_refused_with_the_field_at_fault() {
    use v1::list_headers_request::Which as Headers;
    use v1::list_request::Which;
    let Raw { runtime, channel } = raw();
    let mut messages = v1::messages_client::MessagesClient::new(channel);
    let listed = |which| v1::ListRequest { which };
    let selected =
        |selection, scope| listed(Some(Which::Selected(v1::Selected { selection, scope })));
    let scope =
        wire::scope(&store::Scope { requester: Requester::User(who("VK2DOT")), killed: false });
    let not_nothing = v1::Selection {
        selection: Some(v1::selection::Selection::Not(Box::new(v1::Selection { selection: None }))),
    };
    let no_area =
        v1::Selection { selection: Some(v1::selection::Selection::Area("/WX/".into())) };
    for (request, why) in [
        (listed(None), "which: is absent"),
        (
            listed(Some(Which::PersonalTo(v1::PersonalTo::default()))),
            "personal_to.callsign: \"\" is not a callsign",
        ),
        (
            listed(Some(Which::SentBy(v1::SentBy::default()))),
            "sent_by.callsign: \"\" is not a callsign",
        ),
        (listed(Some(Which::Expired(v1::Lifetimes::default()))), "expired.personal: is absent"),
        (selected(None, Some(scope.clone())), "selected.selection: is absent"),
        (
            selected(Some(not_nothing), Some(scope.clone())),
            "selected.selection.not.selection: is absent",
        ),
        (selected(Some(wire::selection(&Selection::All)), None), "selected.scope: is absent"),
        (
            selected(Some(no_area), Some(scope)),
            "selected.selection.area: \"/WX/\" is not the name of an area",
        ),
    ] {
        let reply = runtime.block_on(messages.list(Request::new(request)));
        assert_eq!(refused(reply.map(|_| ())), why);
    }
    let headers = |which| v1::ListHeadersRequest { which };
    for (request, why) in [
        (headers(None), "which: is absent"),
        (
            headers(Some(Headers::BulletinsSince(v1::BulletinsSince::default()))),
            "bulletins_since.created: is absent",
        ),
    ] {
        let reply = runtime.block_on(messages.list_headers(Request::new(request)));
        assert_eq!(refused(reply.map(|_| ())), why);
    }

    let nothing = v1::FindHeaderRequest { area: "WX".into(), number: 0, requester: None };
    let unnumbered = runtime.block_on(messages.find_header(Request::new(nothing)));
    assert_eq!(refused(unnumbered.map(|_| ())), "number: is absent");
    let nowhere = v1::FindHeaderRequest { area: "/WX/".into(), number: 1, requester: None };
    let nowhere = runtime.block_on(messages.find_header(Request::new(nowhere)));
    assert_eq!(refused(nowhere.map(|_| ())), "area: \"/WX/\" is not the name of an area");
    let mark = |mark| v1::MarkRequest {
        message: Some(wire::reference(&message::Id(1).into())),
        mark,
        requester: Some(wire::requester(Requester::Station)),
    };
    let unmarked = runtime.block_on(messages.mark(Request::new(mark(None))));
    assert_eq!(refused(unmarked), "mark: is absent");
    let year_one_billion = prost_types::Timestamp { seconds: i64::MAX, nanos: 0 };
    let read = v1::mark_request::Mark::Read(v1::ReadMark { at: Some(year_one_billion) });
    let unread = runtime.block_on(messages.mark(Request::new(mark(Some(read)))));
    assert!(refused(unread).starts_with("read.at: "));
    let uncounted = v1::CountUnreadRequest { callsign: "not a call".into() };
    let uncounted = runtime.block_on(messages.count_unread(Request::new(uncounted)));
    assert_eq!(refused(uncounted), "callsign: \"not a call\" is not a callsign");
    let unknown =
        runtime.block_on(messages.knows_bid(Request::new(v1::KnowsBidRequest::default())));
    assert_eq!(refused(unknown), "bid: \"\" is not a BID");
    let unpurged = runtime.block_on(messages.purge(Request::new(v1::PurgeRequest::default())));
    assert_eq!(refused(unpurged), "now: is absent");
}

#[test]
fn a_malformed_request_about_sequences_is_refused_with_the_field_at_fault() {
    let Raw { runtime, channel } = raw();
    let mut messages = v1::messages_client::MessagesClient::new(channel);
    let scope = store::Scope { requester: Requester::User(who("VK2DOT")), killed: false };
    let all = v1::Selected {
        selection: Some(wire::selection(&Selection::All)),
        scope: Some(wire::scope(&scope)),
    };
    let nobodys = v1::Selected { scope: None, ..all.clone() };
    let unnamed = v1::Selected {
        selection: Some(v1::Selection {
            selection: Some(v1::selection::Selection::Sequence("1a".into())),
        }),
        ..all.clone()
    };
    let add = v1::SequenceMark::Add.into();
    for (selected, name, mark, why) in [
        (None, "todo", add, "selected: is absent"),
        (Some(nobodys), "todo", add, "selected.scope: is absent"),
        (
            Some(unnamed),
            "todo",
            add,
            "selected.selection.sequence: a sequence's name is a letter followed by letters and \
             digits, not \"1a\"",
        ),
        (
            Some(all.clone()),
            "new",
            add,
            "name: new is every message not in seen, and cannot name a sequence",
        ),
        (Some(all.clone()), "todo", 0, "mark: is absent"),
        (Some(all), "todo", 99, "mark: is absent"),
    ] {
        let request = v1::MarkSequenceRequest { selected, name: name.into(), mark };
        let reply = runtime.block_on(messages.mark_sequence(Request::new(request)));
        assert_eq!(refused(reply), why);
    }
    let nobody = v1::ListSequencesRequest { operator: String::new() };
    let listed = runtime.block_on(messages.list_sequences(Request::new(nobody)));
    assert_eq!(refused(listed), "operator: \"\" is not a callsign");
    let nobody = v1::ListCategoriesRequest { operator: Some(String::new()) };
    let listed = runtime.block_on(messages.list_categories(Request::new(nobody)));
    assert_eq!(refused(listed), "operator: \"\" is not a callsign");
}

#[test]
fn a_malformed_request_about_the_queue_is_refused_with_the_field_at_fault() {
    let Raw { runtime, channel } = raw();
    let mut queue = v1::queue_client::QueueClient::new(channel);
    let listed = runtime.block_on(queue.list(Request::new(v1::QueueListRequest { which: None })));
    assert_eq!(refused(listed), "which: is absent");
    let which = Some(v1::queue_list_request::Which::PendingFor("?".into()));
    let listed = runtime.block_on(queue.list(Request::new(v1::QueueListRequest { which })));
    assert_eq!(refused(listed), "pending_for: \"?\" is not an address");
    let enqueued = runtime.block_on(queue.enqueue(Request::new(v1::EnqueueRequest {
        id: 1,
        partners: vec!["W1AW".into(), String::new()],
        now: Some(wire::timestamp(NOW)),
        routed: true,
    })));
    assert_eq!(refused(enqueued), "partners[1]: \"\" is not an address");
}

#[test]
fn a_malformed_request_about_the_history_is_refused_with_the_field_at_fault() {
    let Raw { runtime, channel } = raw();
    let mut history = v1::history_client::HistoryClient::new(channel);
    let recorded = runtime.block_on(history.record(Request::new(v1::RecordRequest {
        dst: "WW".into(),
        partner: "W1AW".into(),
        now: Some(wire::timestamp(NOW)),
        outcome: None,
    })));
    assert_eq!(refused(recorded), "outcome: is absent");
    let hops = v1::SetHopsRequest { dst: "WW".into(), partner: "W1AW".into(), hops: 256 };
    let hops = runtime.block_on(history.set_hops(Request::new(hops)));
    assert_eq!(refused(hops), "hops: 256 is more than 255");
    let chosen = v1::SelectPartnerRequest {
        dst: "WW".into(),
        now: Some(wire::timestamp(NOW)),
        reselect: Some(prost_types::Duration { seconds: -1, nanos: 0 }),
    };
    let chosen = runtime.block_on(history.select_partner(Request::new(chosen)));
    assert!(refused(chosen).starts_with("reselect: "));
    let discarded = v1::DiscardStaleRequest { now: Some(wire::timestamp(NOW)), age: None };
    let discarded = runtime.block_on(history.discard_stale(Request::new(discarded)));
    assert_eq!(refused(discarded), "age: is absent");
}
