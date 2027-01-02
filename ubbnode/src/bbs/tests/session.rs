// SPDX-License-Identifier: ISC

use messagesd::test_util::served_with;
use messagesd_client::message as store;
use messagesd_client::{Error, Refusal};
use urf_config::{MailConfig, MailFilterConfig};
use urf_mail::Caller;
use urf_mail::message::Selection;
use urf_mail::message::Type::{Bulletin, Personal};
use urf_mail::message::sequence::Name;
use urf_mail::message::testing::{self, name, new_message, station as to};
use userd_client::auth::Roles;
use userd_client::profile;

use super::*;
use crate::bbs::session::{Placed, ServiceError};
use crate::command::eval::{Commands, Control, Evaluated};
use crate::definitions::Value;
use messagesd_client::delivery::Unsent;

fn seed(
    stores: &Stores,
    kind: message::Type,
    from: &str,
    dst: &str,
    subject: &str,
    body: &str,
) -> message::Id {
    let new = new_message(kind, from, dst, subject, urf_mail::message::testing::NOW);
    stores.messages.create_message(new, body).unwrap()
}

fn user(call: &str) -> Requester {
    Requester::User(who(call))
}

async fn selected(bbs: &Bbs, which: &Selection) -> Vec<message::Entry> {
    bbs.select(which, user(bbs.user().as_str())).await.unwrap()
}

async fn new_messages(bbs: &Bbs) -> Vec<u32> {
    selected(bbs, &Selection::New).await.iter().map(|entry| entry.header.id.0).collect()
}

async fn new_in(bbs: &Bbs, area: &str) -> Vec<String> {
    let area = Box::new(Selection::Area(testing::area(area)));
    let new = Selection::And(area, Box::new(Selection::New));
    selected(bbs, &new).await.iter().map(|entry| entry.name.to_string()).collect()
}

async fn read(bbs: &Bbs, text: &str) -> store::MessageContent {
    let requester = user(bbs.user().as_str());
    let content = bbs.read(&name(text), requester).await.unwrap();
    bbs.mark_shown(&name(text), requester).await;
    content
}

#[tokio::test]
async fn the_user_is_known_by_their_callsign_in_uppercase() {
    assert_eq!(TestBbs::new().bbs("n7lem").user().as_str(), "N7LEM");
}

#[tokio::test]
async fn a_request_is_for_the_sysop_when_the_session_has_proved_it() {
    let bbs = TestBbs::new().bbs("N7LEM");
    assert_eq!(bbs.requester(Proven::Callsign(Role::Sysop.into())), Requester::Sysop(who("N7LEM")));
}

#[tokio::test]
async fn a_request_is_for_a_traffic_handler_when_the_session_has_proved_one() {
    let bbs = TestBbs::new().bbs("N7LEM");
    let handler = Proven::Callsign(Role::TrafficHandler.into());
    assert_eq!(bbs.requester(handler), Requester::Handler(who("N7LEM")));
}

#[tokio::test]
async fn a_request_is_for_a_user_when_the_session_has_not_proved_the_sysop() {
    let bbs = TestBbs::new().bbs("N7LEM");
    assert_eq!(bbs.requester(Proven::Nothing), Requester::User(who("N7LEM")));
    assert_eq!(bbs.requester(Proven::Callsign(Roles::default())), Requester::User(who("N7LEM")));
}

async fn a_held_message_is_noticed_to(noticed: &str, sys_messages_to_sysop: bool) {
    let filters = MailFilterConfig { bad_words: vec!["spam".into()], ..Default::default() };
    let mail = MailConfig { filters, sys_messages_to_sysop, ..Default::default() };
    let t = TestBbs::over(served_with(mail));
    let bbs = t.bbs("KZ2X");

    let held = bbs
        .store(Caller::OverTheAir, Personal, to("VK2DOT", ""), "Offer", "cheap spam")
        .await
        .unwrap();

    assert_eq!(held, SendResult::Held(Some(name("KZ2X/SENT/1"))));
    assert_eq!(new_in(&bbs, "VK2DOT").await, [] as [String; 0]);
    assert_eq!(new_in(&bbs, "KZ2X/SENT").await, [] as [String; 0]);
    let notice = t.messages.get_header(message::Id(2), Requester::Station).await.unwrap();
    assert_eq!(
        (notice.from, notice.dst, notice.subject),
        (testing::originator("SYSTEM"), to(noticed, ""), "Held message /VK2DOT/1".into())
    );
    assert_eq!(
        t.messages.read_body(message::Id(2), Requester::Station).await.unwrap(),
        "Held message /VK2DOT/1: a hold filter matched\nFrom KZ2X to VK2DOT: Offer\n"
    );
}

#[tokio::test]
async fn a_held_message_is_noticed_to_sysop() {
    a_held_message_is_noticed_to("SYSOP", false).await;
}

#[tokio::test]
async fn a_held_message_is_noticed_to_the_station_callsign_when_configured() {
    a_held_message_is_noticed_to("N7LEM", true).await;
}

#[tokio::test]
async fn a_message_read_is_seen_and_stays_seen_in_a_later_session() {
    let t = TestBbs::new();
    seed(&t.stores, Bulletin, "W1AW", "WX", "Weather", "wx");
    seed(&t.stores, Personal, "W1AW", "N7LEM", "Letter", "hi");
    seed(&t.stores, Personal, "W1AW", "N7LEM", "Note", "note");
    seed(&t.stores, Bulletin, "W1AW", "DX", "Spots", "dx");

    let first = t.bbs("N7LEM");
    assert_eq!(new_messages(&first).await, [1, 2, 3, 4]);
    assert_eq!(new_messages(&first).await, [1, 2, 3, 4], "a listing marks nothing");
    assert_eq!(read(&first, "WX/1").await.body, "wx");
    assert_eq!(read(&first, "N7LEM/1").await.body, "hi");
    assert_eq!(read(&first, "N7LEM/2").await.body, "note");
    assert_eq!(new_messages(&first).await, [4]);
    drop(first);

    assert_eq!(new_messages(&t.bbs("N7LEM")).await, [4]);
    assert_eq!(new_messages(&t.bbs("KZ2X")).await, [1, 4]);
}

#[tokio::test]
async fn a_message_is_seen_by_whoever_sent_it_and_new_to_whom_it_is_for() {
    let t = TestBbs::new();
    let sender = t.bbs("N7LEM");
    let sent =
        sender.store(Caller::OverTheAir, Personal, to("K1ABC", ""), "hello", "body").await.unwrap();

    assert_eq!(sent, SendResult::Saved(Some(name("N7LEM/SENT/1"))));
    assert_eq!(new_messages(&sender).await, [] as [u32; 0]);
    assert_eq!(new_in(&sender, "K1ABC").await, [] as [String; 0]);
    assert_eq!(new_in(&sender, "N7LEM/SENT").await, [] as [String; 0]);
    assert_eq!(new_messages(&t.bbs("K1ABC")).await, [1]);
}

#[tokio::test]
async fn a_message_one_sends_to_oneself_is_new() {
    let bbs = TestBbs::new().bbs("N7LEM");
    let sent =
        bbs.store(Caller::OverTheAir, Personal, to("N7LEM", ""), "note", "body").await.unwrap();

    assert_eq!(sent, SendResult::Saved(Some(name("N7LEM/SENT/1"))));
    assert_eq!(new_messages(&bbs).await, [1]);
    assert_eq!(new_in(&bbs, "N7LEM").await, ["/N7LEM/1"]);
    assert_eq!(new_in(&bbs, "N7LEM/SENT").await, [] as [String; 0]);
}

#[tokio::test]
async fn a_bulletin_one_sends_is_new_to_others_and_not_to_oneself() {
    let t = TestBbs::new();
    let bbs = t.bbs("N7LEM");
    bbs.store(Caller::OverTheAir, Bulletin, to("WX", ""), "Rain", "wx").await.unwrap();

    assert_eq!(new_in(&bbs, "WX").await, [] as [String; 0]);
    assert_eq!(new_in(&bbs, "N7LEM/SENT").await, [] as [String; 0]);
    let new_to = async |call: &str| -> Vec<usize> {
        t.messages.categories(Some(&who(call))).await.unwrap().iter().map(|c| c.new).collect()
    };
    assert_eq!(new_to("N7LEM").await, [0]);
    assert_eq!(new_to("KZ2X").await, [1]);
}

#[tokio::test]
async fn a_message_is_seen_in_the_area_it_is_read_in_and_no_other() {
    let t = TestBbs::new();
    let bbs = t.bbs("N7LEM");
    seed(&t.stores, Personal, "N7LEM", "N7LEM", "Note", "one");
    seed(&t.stores, Personal, "N7LEM", "N7LEM", "Note", "two");

    let first = read(&bbs, "N7LEM/SENT/1").await;
    assert_eq!(first.name, name("N7LEM/SENT/1"));
    assert_eq!(first.body, "one");
    assert_eq!(new_in(&bbs, "N7LEM").await, ["/N7LEM/1", "/N7LEM/2"]);
    assert_eq!(new_in(&bbs, "N7LEM/SENT").await, ["/N7LEM/SENT/2"]);

    let second = read(&bbs, "N7LEM/2").await;
    assert_eq!(second.name, name("N7LEM/2"));
    assert_eq!(second.body, "two");
    assert_eq!(new_in(&bbs, "N7LEM").await, ["/N7LEM/1"]);
    assert_eq!(new_in(&bbs, "N7LEM/SENT").await, ["/N7LEM/SENT/2"]);
}

#[tokio::test]
async fn a_message_whose_body_is_not_shown_is_not_seen() {
    let t = TestBbs::new();
    let bbs = t.bbs("N7LEM");
    let n7lem = user("N7LEM");
    seed(&t.stores, Bulletin, "W1AW", "WX", "Weather", "wx");
    seed(&t.stores, Bulletin, "W1AW", "DX", "Spots", "dx");
    let killed = seed(&t.stores, Bulletin, "W1AW", "ALL", "Gone", "gone");
    seed(&t.stores, Personal, "W1AW", "K1ABC", "Hi", "hi");
    t.messages.kill_message(killed, Requester::Station).await.unwrap();

    bbs.reply_to(&name("WX/1"), Caller::OverTheAir, n7lem).await.unwrap();
    let vk2dot = "VK2DOT".parse::<station::Id>().unwrap();
    bbs.copy_to(&name("DX/1"), &vk2dot, Caller::OverTheAir, n7lem).await.unwrap();
    let refused = bbs.read(&name("ALL/1"), n7lem).await;
    assert!(
        matches!(&refused, Err(ServiceError::Killed(gone)) if *gone == name("ALL/1")),
        "{refused:?}"
    );
    let refused = bbs.read(&name("K1ABC/1"), n7lem).await;
    assert!(
        matches!(
            refused,
            Err(ServiceError::Messagesd(Error::Refused(Refusal::NotYours(message::Id(4)))))
        ),
        "{refused:?}"
    );
    t.messages.unkill_message(killed, Requester::Station).await.unwrap();

    let seen = selected(&bbs, &Selection::Sequence(Name::seen())).await;
    let seen: Vec<u32> = seen.iter().map(|entry| entry.header.id.0).collect();
    assert_eq!(seen, [5], "only the copy that N7LEM sent");
}

#[tokio::test]
async fn a_copy_of_a_message_has_the_bytes_of_the_original() {
    let t = TestBbs::new();
    let original = urf_mail::Delivery {
        msg_type: Bulletin,
        from: testing::originator("W1AW"),
        dst: to("WX", ""),
        bid: None,
        subject: "Weather".into(),
        body: bytes::Bytes::from_static(b"caf\xe9"),
        attachments: Vec::new(),
    };
    t.messages.submit(Caller::OverTheAir, original).await.unwrap();

    let vk2dot = "VK2DOT".parse::<station::Id>().unwrap();
    t.bbs("N7LEM")
        .copy_to(&name("WX/1"), &vk2dot, Caller::OverTheAir, user("N7LEM"))
        .await
        .unwrap();
    let copy = t.messages.read_body(message::Id(2), Requester::Station).await.unwrap();
    assert_eq!(Vec::<u8>::from(copy), b"caf\xe9");
}

#[tokio::test]
async fn a_copy_of_a_message_carries_its_files() {
    let t = TestBbs::new();
    let original = urf_mail::Delivery {
        msg_type: Bulletin,
        from: testing::originator("W1AW"),
        dst: to("WX", ""),
        bid: None,
        subject: "Weather".into(),
        body: bytes::Bytes::from_static(b"Sunny"),
        attachments: vec![
            urf_mail::Attachment::new("map.gif".into(), "image/gif".into(), vec![1, 2]),
            urf_mail::Attachment::new("notes.txt".into(), "text/plain".into(), "QRV".as_bytes()),
        ],
    };
    t.messages.submit(Caller::OverTheAir, original).await.unwrap();

    let vk2dot = "VK2DOT".parse::<station::Id>().unwrap();
    t.bbs("N7LEM")
        .copy_to(&name("WX/1"), &vk2dot, Caller::OverTheAir, user("N7LEM"))
        .await
        .unwrap();
    let copy = t.messages.get_header(message::Id(2), Requester::Station).await.unwrap();
    assert_eq!(
        copy.attachments,
        [
            message::Attachment {
                name: "map.gif".into(),
                content_type: "image/gif".into(),
                size: 2
            },
            message::Attachment {
                name: "notes.txt".into(),
                content_type: "text/plain".into(),
                size: 3
            },
        ]
    );
    let files = t.messages.read_attachments(&copy, Requester::Station).await.unwrap();
    assert_eq!(files, [vec![1, 2], b"QRV".to_vec()]);
}

#[tokio::test]
async fn a_message_is_read_by_its_name() {
    let t = TestBbs::new();
    seed(&t.stores, Personal, "W1AW", "N7LEM", "Hello", "body text");
    let content = read(&t.bbs("N7LEM"), "N7LEM/1").await;
    assert_eq!(content.header.subject.as_bstr(), "Hello");
    assert_eq!(content.body, "body text");
}

#[tokio::test]
async fn a_number_that_the_area_does_not_have_is_not_found() {
    let bbs = TestBbs::new().bbs("N7LEM");
    let absent = name("N7LEM/999");
    let refused = bbs.read(&absent, user("N7LEM")).await;
    assert!(
        matches!(
            &refused,
            Err(ServiceError::Messagesd(Error::Refused(Refusal::NoneAt(at)))) if *at == absent
        ),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_personal_message_shown_to_its_addressee_is_marked_read() {
    let t = TestBbs::new();
    let id = seed(&t.stores, Personal, "W1AW", "N7LEM", "Hello", "body");
    read(&t.bbs("N7LEM"), "N7LEM/1").await;
    let header = t.messages.get_header(id, Requester::Station).await.unwrap();
    assert_eq!(header.read_at, Some(urf_mail::message::testing::NOW));
}

#[tokio::test]
async fn a_personal_message_shown_to_its_sender_is_not_marked_read() {
    let t = TestBbs::new();
    let id = seed(&t.stores, Personal, "N7LEM", "W1AW", "Hello", "body");
    read(&t.bbs("N7LEM"), "W1AW/1").await;
    let header = t.messages.get_header(id, Requester::Station).await.unwrap();
    assert_eq!(header.read_at, None);
}

#[tokio::test]
async fn a_message_that_is_copied_or_replied_to_before_it_is_read_is_still_listed_as_unread() {
    let t = TestBbs::new();
    let mut w1aw = t.ui("W1AW");
    compose(&mut w1aw, "/W1AW/SENT/1", "N7LEM", "Hello", "body").await;
    compose(&mut w1aw, "/W1AW/SENT/2", "N7LEM", "Notice", "body").await;

    let mut ui = t.ui("N7LEM");
    assert_eq!(say(&mut ui, "SC 1 VK2DOT").await, said("Message /N7LEM/SENT/1 saved.\n"));
    assert_eq!(say(&mut ui, "SR 2").await, said("Reply to W1AW -- Subject: Re: Notice\n"));

    let hello = "    1 P   N    W1AW       N7LEM      Hello\n";
    let notice = "    2 P   N    W1AW       N7LEM      Notice\n";
    assert_eq!(say(&mut ui, "LM").await, areas::listing(&[hello, notice]));
}

#[tokio::test]
async fn a_message_that_no_filter_matches_is_saved() {
    let bbs = TestBbs::new().bbs("N7LEM");
    let sent = bbs
        .store(Caller::OverTheAir, Personal, to("W1AW", ""), "Hello", "body text")
        .await
        .unwrap();
    assert_eq!(sent, SendResult::Saved(Some(name("N7LEM/SENT/1"))));
}

fn filtered(filters: MailFilterConfig) -> Bbs {
    let mail = MailConfig { filters, ..Default::default() };
    TestBbs::over(served_with(mail)).bbs("N7LEM")
}

#[tokio::test]
async fn a_message_that_a_filter_rejects_is_rejected() {
    let bbs = filtered(MailFilterConfig {
        reject: urf_config::MailPatterns { to: vec!["BANNED".into()], ..Default::default() },
        ..Default::default()
    });
    let sent =
        bbs.store(Caller::OverTheAir, Personal, to("BANNED", ""), "Hello", "body").await.unwrap();
    assert_eq!(sent, SendResult::Rejected);
}

#[tokio::test]
async fn a_message_that_a_filter_holds_is_held() {
    let bbs = filtered(MailFilterConfig {
        hold: urf_config::MailPatterns { to: vec!["SUSPECT".into()], ..Default::default() },
        ..Default::default()
    });
    let sent =
        bbs.store(Caller::OverTheAir, Personal, to("SUSPECT", ""), "Hello", "body").await.unwrap();
    assert_eq!(sent, SendResult::Held(Some(name("N7LEM/SENT/1"))));
}

#[tokio::test]
async fn a_message_to_the_internet_is_refused_when_messagesd_has_no_gateway() {
    let t = TestBbs::new();
    let ann = message::Destination::Email("ann@example.org".parse().unwrap());
    let sent =
        t.bbs("N7LEM").store(Caller::OverTheAir, Personal, ann, "Hello", "body").await.unwrap();
    assert_eq!(sent, SendResult::Unsent(Unsent::NoGateway));
    assert_eq!(t.messages.message_count().await.unwrap(), 0);
}

/// A message composed here is queued for the partner it is addressed
/// for, not merely stored.
#[tokio::test]
async fn a_message_sent_here_is_queued_for_its_partner() {
    let t = TestBbs::new();
    let bbs = t.bbs("N7LEM");
    let partner = "W1AW".parse::<station::Id>().unwrap();
    assert_eq!(
        t.messages.pending_for_remote(&partner).await.unwrap(),
        [],
        "nothing is queued before the send"
    );

    let sent = bbs
        .store(Caller::OverTheAir, Personal, to("W1AW", ""), "Hello", "body text")
        .await
        .unwrap();
    assert_eq!(sent, SendResult::Saved(Some(name("N7LEM/SENT/1"))));

    assert_eq!(
        t.messages.pending_for_remote(&partner).await.unwrap(),
        [message::Id(1)],
        "the message this station composed is queued for W1AW"
    );
}

/// A message is routed even if nobody told the forward task about it,
/// because the store remembers that it has not been considered.
///
/// A producer that forgets to tell the task, or a daemon that dies
/// between storing and routing, only delays the message until the next
/// scan.
#[tokio::test]
async fn a_message_stored_behind_the_forward_task_is_routed_on_the_next_scan() {
    let t = TestBbs::new();
    let forward = t.mail().forward;
    let partner = "W1AW".parse::<station::Id>().unwrap();

    // Write straight to the store, as another producer might, without
    // telling the forward task.
    let id = seed(&t.stores, Personal, "N7LEM", "W1AW", "Unannounced", "body");
    assert_eq!(
        t.messages.pending_for_remote(&partner).await.unwrap(),
        [],
        "nothing is queued while nobody has looked"
    );

    assert_eq!(forward.route_pending().await.unwrap(), 1, "one to consider");
    assert_eq!(
        t.messages.pending_for_remote(&partner).await.unwrap(),
        [id],
        "the scan found it and queued it"
    );

    // A second scan does not consider it again.
    assert_eq!(forward.route_pending().await.unwrap(), 0);
}

/// A message for a local user is stored and is queued for no partner.
#[tokio::test]
async fn a_message_for_a_local_user_is_queued_for_no_one() {
    let t = TestBbs::new();
    let sent = t
        .bbs("N7LEM")
        .store(Caller::OverTheAir, Personal, to("N7LEM", ""), "To myself", "body")
        .await
        .unwrap();
    assert_eq!(sent, SendResult::Saved(Some(name("N7LEM/SENT/1"))));
    assert_eq!(
        t.messages.pending_for_remote(&"W1AW".parse::<station::Id>().unwrap()).await.unwrap(),
        [],
        "a message for a local user goes to no partner"
    );
}

#[tokio::test]
async fn a_user_with_no_profile_is_shown_a_blank_one_and_none_is_made() {
    let t = TestBbs::new();
    let blank = profile::Profile::new(&who("N7LEM"), urf_mail::message::testing::NOW);
    let shown = t.bbs("N7LEM").profile().await.unwrap();
    assert_eq!(shown.call.as_str(), "N7LEM");
    assert_eq!(shown, blank);
    assert_eq!(t.users.profiles.get(&who("N7LEM")).await.unwrap(), None);
}

async fn profile_after(line: &str) -> profile::Profile {
    let t = TestBbs::new();
    say(&mut t.ui("N7LEM"), line).await;
    t.users.profiles.get(&who("N7LEM")).await.unwrap().unwrap()
}

#[tokio::test]
async fn name_changes_the_name_in_the_profile() {
    assert_eq!(profile_after("NAME Dan Cross").await.name, "Dan Cross");
}

#[tokio::test]
async fn homebbs_changes_the_home_bbs_in_the_profile() {
    let profile = profile_after("HOMEBBS N7LEM.#WA.USA.NOAM").await;
    assert_eq!(profile.homebbs, message::At::new("N7LEM.#WA.USA.NOAM"));
    assert_eq!(profile.hier, urf_mail::ha::Bbs::new("N7LEM.#WA.USA.NOAM"));
}

#[tokio::test]
async fn qth_changes_the_location_in_the_profile() {
    assert_eq!(profile_after("QTH Seattle, WA").await.qth, "Seattle, WA");
}

#[tokio::test]
async fn a_carriage_return_in_a_qth_is_kept_as_a_space() {
    let profile = profile_after("QTH Seattle\rOn 261226 K1ABC/U @ N7LEM zip ? Ann ?").await;
    assert_eq!(profile.qth, "Seattle On 261226 K1ABC/U @ N7LEM zip ? Ann ?");
}

#[tokio::test]
async fn zip_changes_the_postal_code_in_the_profile() {
    assert_eq!(profile_after("ZIP 98101").await.zip, "98101");
}

#[tokio::test]
async fn the_home_bbs_a_user_sets_is_kept_while_the_white_pages_are_not_broadcast() {
    let t = TestBbs::new();
    say(&mut t.ui("N7LEM"), "HOMEBBS N7LEM.#WA.USA.NOAM").await;
    assert_eq!(
        t.users.wp.lookup_homebbs(&who("N7LEM")).await.unwrap(),
        message::At::new("N7LEM.#WA.USA.NOAM")
    );
}

#[tokio::test]
async fn a_reply_goes_back_to_whoever_sent_it_under_the_same_subject() {
    let bbs = TestBbs::new().bbs("K1ABC");
    let k1abc = user("K1ABC");
    let answer = Composition {
        kind: Personal,
        dst: to("K1ABC", ""),
        subject: Some("Re: a question".into()),
    };
    bbs.store(Caller::OverTheAir, Personal, to("K1ABC", ""), "a question", "body").await.unwrap();
    let nowhere: Option<Placed> = None;
    assert_eq!(
        bbs.reply_to(&name("K1ABC/1"), Caller::OverTheAir, k1abc).await.unwrap(),
        (answer.clone(), nowhere.clone())
    );

    bbs.store(Caller::OverTheAir, Personal, to("K1ABC", ""), "Re: a question", "body")
        .await
        .unwrap();
    assert_eq!(
        bbs.reply_to(&name("K1ABC/2"), Caller::OverTheAir, k1abc).await.unwrap(),
        (answer, nowhere),
        "a reply to a reply does not stack up Re:"
    );
}

#[tokio::test]
async fn send_returns_the_message_it_begins() {
    let t = TestBbs::new();
    let mut context = BbsContext::new(t.bbs("K1ABC"));
    let mut state = session_of("K1ABC", Proven::Nothing);
    let send = BbsCommands::Send { kind: Bulletin, dst: to("WX", "NOAM") };
    let begun = Composition { kind: Bulletin, dst: to("WX", "NOAM"), subject: None };
    assert_eq!(
        send.run(&mut context, &mut state).await,
        Ok(Evaluated { value: None, control: Control::Compose(Box::new(begun)) })
    );
}

#[tokio::test]
async fn reply_returns_the_message_it_begins_and_says_whom_it_answers() {
    let t = TestBbs::new();
    seed(&t.stores, Personal, "VK2DOT", "K1ABC", "a question", "body");
    let mut context = BbsContext::new(t.bbs("K1ABC"));
    let mut state = session_of("K1ABC", Proven::Nothing);
    let reply = BbsCommands::Reply { which: testing::selected("K1ABC/1") };
    let begun = Composition {
        kind: Personal,
        dst: to("VK2DOT", ""),
        subject: Some("Re: a question".into()),
    };
    let said = "Reply to VK2DOT -- Subject: Re: a question\n";
    assert_eq!(
        reply.run(&mut context, &mut state).await,
        Ok(Evaluated {
            value: Some(Value::Text(said.into())),
            control: Control::Compose(Box::new(begun))
        })
    );
}

#[tokio::test]
async fn a_reply_to_an_email_sender_goes_to_the_address_as_written() {
    let t = with_isp_gateway();
    let from = "SMTP:john.wiseman@ntlworld.com";
    seed(&t.stores, Personal, from, "K1ABC", "hello", "body");
    let (composing, placed) =
        t.bbs("K1ABC").reply_to(&name("K1ABC/1"), Caller::OverTheAir, user("K1ABC")).await.unwrap();
    assert_eq!(placed, None);
    assert_eq!(composing.dst.to_bstring(), "SMTP:john.wiseman@ntlworld.com");
}

#[tokio::test]
async fn a_copy_goes_to_another_station_word_for_word() {
    let t = TestBbs::new();
    let bbs = t.bbs("K1ABC");
    bbs.store(Caller::OverTheAir, Personal, to("K1ABC", ""), "a notice", "the body\nof it")
        .await
        .unwrap();

    let vk2dot = "VK2DOT".parse::<station::Id>().unwrap();
    let copied =
        bbs.copy_to(&name("K1ABC/1"), &vk2dot, Caller::OverTheAir, user("K1ABC")).await.unwrap();

    assert_eq!(copied, (SendResult::Saved(Some(name("K1ABC/SENT/2"))), None));
    let all = selected(&bbs, &Selection::All).await;
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].header.dst, to("VK2DOT", ""));
    assert_eq!(all[1].header.subject.as_bstr(), "a notice");
    assert_eq!(all[1].header.from.to_bstring(), "K1ABC", "a copy is sent by whoever copied it");
    assert_eq!(all[1].name, name("VK2DOT/1"));
    assert_eq!(read(&bbs, "VK2DOT/1").await.body, "the body\nof it");
}

#[tokio::test]
async fn the_bbs_stamps_and_ages_messages_by_the_clock_it_is_given() {
    let t = TestBbs::new();
    let now = urf_mail::message::testing::NOW;
    let bbs = t.bbs("K1ABC");
    let long_ago = now - jiff::SignedDuration::from_hours(24 * 40);
    let old = new_message(Personal, "W1AW", "K1ABC", "long ago", long_ago);
    let old = t.stores.messages.create_message(old, "old").unwrap();
    bbs.store(Caller::OverTheAir, Personal, to("K1ABC", ""), "today", "new").await.unwrap();

    let all = selected(&bbs, &Selection::All).await;
    assert_eq!(all[1].header.created, now, "stored at the clock's moment");
    let aged = selected(&bbs, &Selection::OlderThan(30)).await;
    assert_eq!(aged.iter().map(|entry| entry.header.id).collect::<Vec<_>>(), [old]);
    read(&bbs, "K1ABC/1").await;
    let header = t.messages.get_header(old, Requester::Station).await.unwrap();
    assert_eq!(header.read_at, Some(now), "read at the clock's moment");
}
