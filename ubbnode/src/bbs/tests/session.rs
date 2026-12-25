// SPDX-License-Identifier: ISC

use messagesd::test_util::served_with;
use messagesd_client::message as store;
use urf::config::{MailConfig, MailFilterConfig};
use urf::mail::message::Selection;
use urf::mail::message::Type::{Bulletin, Personal, Traffic};
use urf::mail::message::sequence::Name;
use urf::mail::message::testing::{self, name, new_message, station as to};
use urf::mail::user;

use super::*;
use crate::bbs::session::{Placed, Taken};

fn seed(
    messages: &store::Handle,
    kind: message::Type,
    from: &str,
    dst: &str,
    subject: &str,
    body: &str,
) -> message::Id {
    let new = new_message(kind, from, dst, subject, messagesd::test_util::bbs::NOW);
    messages.create_message(new, body).unwrap()
}

fn user(call: &str) -> Requester {
    Requester::User(who(call))
}

fn selected(bbs: &Bbs, which: &Selection) -> Vec<message::Entry> {
    bbs.select(which, user(bbs.user().as_str())).unwrap()
}

fn new_messages(bbs: &Bbs) -> Vec<u32> {
    selected(bbs, &Selection::New).iter().map(|entry| entry.header.id.0).collect()
}

fn new_in(bbs: &Bbs, area: &str) -> Vec<String> {
    let area = Box::new(Selection::Area(testing::area(area)));
    let new = Selection::And(area, Box::new(Selection::New));
    selected(bbs, &new).iter().map(|entry| entry.name.to_string()).collect()
}

fn read(bbs: &Bbs, text: &str) -> store::MessageContent {
    match bbs.read(&name(text), user(bbs.user().as_str())).unwrap() {
        Read::Message(content) => *content,
        refused => panic!("{text}: {refused:?}"),
    }
}

#[tokio::test]
async fn the_user_is_known_by_their_callsign_in_uppercase() {
    assert_eq!(TestBbs::new().bbs("n7lem").user().as_str(), "N7LEM");
}

#[tokio::test]
async fn a_request_is_for_the_sysop_when_the_session_has_proved_it() {
    let bbs = TestBbs::new().bbs("N7LEM");
    assert_eq!(bbs.requester(Proven::Sysop), Requester::Sysop(who("N7LEM")));
}

#[tokio::test]
async fn a_request_is_for_a_user_when_the_session_has_not_proved_the_sysop() {
    let bbs = TestBbs::new().bbs("N7LEM");
    assert_eq!(bbs.requester(Proven::Nothing), Requester::User(who("N7LEM")));
    assert_eq!(bbs.requester(Proven::Callsign), Requester::User(who("N7LEM")));
}

async fn a_held_message_is_noticed_to(noticed: &str, sys_messages_to_sysop: bool) {
    let filters = MailFilterConfig { bad_words: vec!["spam".into()], ..Default::default() };
    let mail = MailConfig { filters, sys_messages_to_sysop, ..Default::default() };
    let t = TestBbs::over(served_with(mail).client.messages);
    let bbs = t.bbs("KZ2X");

    let held = bbs.store(Personal, to("VK2DOT", ""), "Offer", "cheap spam").unwrap();

    assert_eq!(held, SendResult::Held(name("KZ2X/SENT/1")));
    assert_eq!(new_in(&bbs, "VK2DOT"), [] as [String; 0]);
    assert_eq!(new_in(&bbs, "KZ2X/SENT"), [] as [String; 0]);
    let notice = t.messages.get_header(message::Id(2), Requester::Station).unwrap().unwrap();
    assert_eq!(
        (notice.from, notice.dst, notice.subject.as_str()),
        ("SYSTEM".into(), to(noticed, ""), "Held message /VK2DOT/1")
    );
    assert_eq!(
        t.messages.read_body(message::Id(2), Requester::Station).unwrap(),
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
    seed(&t.messages, Bulletin, "W1AW", "WX", "Weather", "wx");
    seed(&t.messages, Personal, "W1AW", "N7LEM", "Letter", "hi");
    seed(&t.messages, Traffic, "W1AW", "N7LEM", "QTC 1", "tfc");
    seed(&t.messages, Bulletin, "W1AW", "DX", "Spots", "dx");

    let first = t.bbs("N7LEM");
    assert_eq!(new_messages(&first), [1, 2, 3, 4]);
    assert_eq!(new_messages(&first), [1, 2, 3, 4], "a listing marks nothing");
    assert_eq!(read(&first, "WX/1").body, "wx");
    assert_eq!(read(&first, "N7LEM/1").body, "hi");
    assert_eq!(read(&first, "N7LEM/2").body, "tfc");
    assert_eq!(new_messages(&first), [4]);
    drop(first);

    assert_eq!(new_messages(&t.bbs("N7LEM")), [4]);
    assert_eq!(new_messages(&t.bbs("KZ2X")), [1, 4]);
}

#[tokio::test]
async fn a_message_is_seen_by_whoever_sent_it_and_new_to_whom_it_is_for() {
    let t = TestBbs::new();
    let sender = t.bbs("N7LEM");
    let sent = sender.store(Personal, to("K1ABC", ""), "hello", "body").unwrap();

    assert_eq!(sent, SendResult::Saved(name("N7LEM/SENT/1")));
    assert_eq!(new_messages(&sender), [] as [u32; 0]);
    assert_eq!(new_in(&sender, "K1ABC"), [] as [String; 0]);
    assert_eq!(new_in(&sender, "N7LEM/SENT"), [] as [String; 0]);
    assert_eq!(new_messages(&t.bbs("K1ABC")), [1]);
}

#[tokio::test]
async fn a_message_one_sends_to_oneself_is_new() {
    let bbs = TestBbs::new().bbs("N7LEM");
    let sent = bbs.store(Personal, to("N7LEM", ""), "note", "body").unwrap();

    assert_eq!(sent, SendResult::Saved(name("N7LEM/SENT/1")));
    assert_eq!(new_messages(&bbs), [1]);
    assert_eq!(new_in(&bbs, "N7LEM"), ["/N7LEM/1"]);
    assert_eq!(new_in(&bbs, "N7LEM/SENT"), [] as [String; 0]);
}

#[tokio::test]
async fn a_bulletin_one_sends_is_new_to_others_and_not_to_oneself() {
    let t = TestBbs::new();
    let bbs = t.bbs("N7LEM");
    bbs.store(Bulletin, to("WX", ""), "Rain", "wx").unwrap();

    assert_eq!(new_in(&bbs, "WX"), [] as [String; 0]);
    assert_eq!(new_in(&bbs, "N7LEM/SENT"), [] as [String; 0]);
    let new_to = |call: &str| -> Vec<usize> {
        t.messages.categories(Some(&who(call))).unwrap().iter().map(|c| c.new).collect()
    };
    assert_eq!(new_to("N7LEM"), [0]);
    assert_eq!(new_to("KZ2X"), [1]);
}

#[tokio::test]
async fn a_message_is_seen_in_the_area_it_is_read_in_and_no_other() {
    let t = TestBbs::new();
    let bbs = t.bbs("N7LEM");
    seed(&t.messages, Personal, "N7LEM", "N7LEM", "Note", "one");
    seed(&t.messages, Personal, "N7LEM", "N7LEM", "Note", "two");

    let first = read(&bbs, "N7LEM/SENT/1");
    assert_eq!((first.name, first.body.as_str()), (name("N7LEM/SENT/1"), "one"));
    assert_eq!(new_in(&bbs, "N7LEM"), ["/N7LEM/1", "/N7LEM/2"]);
    assert_eq!(new_in(&bbs, "N7LEM/SENT"), ["/N7LEM/SENT/2"]);

    let second = read(&bbs, "N7LEM/2");
    assert_eq!((second.name, second.body.as_str()), (name("N7LEM/2"), "two"));
    assert_eq!(new_in(&bbs, "N7LEM"), ["/N7LEM/1"]);
    assert_eq!(new_in(&bbs, "N7LEM/SENT"), ["/N7LEM/SENT/2"]);
}

#[tokio::test]
async fn a_message_whose_body_is_not_shown_is_not_seen() {
    let t = TestBbs::new();
    let bbs = t.bbs("N7LEM");
    let n7lem = user("N7LEM");
    seed(&t.messages, Bulletin, "W1AW", "WX", "Weather", "wx");
    seed(&t.messages, Bulletin, "W1AW", "DX", "Spots", "dx");
    let killed = seed(&t.messages, Bulletin, "W1AW", "ALL", "Gone", "gone");
    seed(&t.messages, Personal, "W1AW", "K1ABC", "Hi", "hi");
    t.messages.kill_message(killed, Requester::Station).unwrap();

    assert!(matches!(bbs.reply_to(&name("WX/1"), n7lem).await.unwrap(), Taken::Got(_)));
    let vk2dot = station::Id::parse("VK2DOT").unwrap();
    assert!(matches!(bbs.copy_to(&name("DX/1"), &vk2dot, n7lem).unwrap(), Taken::Got(_)));
    assert!(read(&bbs, "ALL/1").header.killed);
    assert_eq!(bbs.read(&name("K1ABC/1"), n7lem).unwrap(), Read::NotYours);
    t.messages.unkill_message(killed, Requester::Station).unwrap();

    let seen = selected(&bbs, &Selection::Sequence(Name::seen()));
    let seen: Vec<u32> = seen.iter().map(|entry| entry.header.id.0).collect();
    assert_eq!(seen, [5], "only the copy that N7LEM sent");
}

#[tokio::test]
async fn a_message_is_read_by_its_name() {
    let t = TestBbs::new();
    seed(&t.messages, Personal, "W1AW", "N7LEM", "Hello", "body text");
    let content = read(&t.bbs("N7LEM"), "N7LEM/1");
    assert_eq!((content.header.subject.as_str(), content.body.as_str()), ("Hello", "body text"));
}

#[tokio::test]
async fn a_number_that_the_area_does_not_have_is_not_found() {
    let bbs = TestBbs::new().bbs("N7LEM");
    assert_eq!(bbs.read(&name("N7LEM/999"), user("N7LEM")).unwrap(), Read::NotFound);
}

#[tokio::test]
async fn a_personal_message_shown_to_its_addressee_is_marked_read() {
    let t = TestBbs::new();
    let id = seed(&t.messages, Personal, "W1AW", "N7LEM", "Hello", "body");
    read(&t.bbs("N7LEM"), "N7LEM/1");
    let header = t.messages.get_header(id, Requester::Station).unwrap().unwrap();
    assert_eq!(header.read_at, Some(messagesd::test_util::bbs::NOW));
}

#[tokio::test]
async fn a_personal_message_shown_to_its_sender_is_not_marked_read() {
    let t = TestBbs::new();
    let id = seed(&t.messages, Personal, "N7LEM", "W1AW", "Hello", "body");
    read(&t.bbs("N7LEM"), "W1AW/1");
    let header = t.messages.get_header(id, Requester::Station).unwrap().unwrap();
    assert_eq!(header.read_at, None);
}

#[tokio::test]
async fn a_message_that_no_filter_matches_is_saved() {
    let bbs = TestBbs::new().bbs("N7LEM");
    let sent = bbs.store(Personal, to("W1AW", ""), "Hello", "body text").unwrap();
    assert_eq!(sent, SendResult::Saved(name("N7LEM/SENT/1")));
}

fn filtered(filters: MailFilterConfig) -> Bbs {
    let mail = MailConfig { filters, ..Default::default() };
    TestBbs::over(served_with(mail).client.messages).bbs("N7LEM")
}

#[tokio::test]
async fn a_message_that_a_filter_rejects_is_rejected() {
    let bbs = filtered(MailFilterConfig { rej_to: vec!["BANNED".into()], ..Default::default() });
    let sent = bbs.store(Personal, to("BANNED", ""), "Hello", "body").unwrap();
    assert_eq!(sent, SendResult::Rejected);
}

#[tokio::test]
async fn a_message_that_a_filter_holds_is_held() {
    let bbs = filtered(MailFilterConfig { hold_to: vec!["SUSPECT".into()], ..Default::default() });
    let sent = bbs.store(Personal, to("SUSPECT", ""), "Hello", "body").unwrap();
    assert_eq!(sent, SendResult::Held(name("N7LEM/SENT/1")));
}

#[tokio::test]
async fn a_message_to_the_internet_is_refused_when_messagesd_has_no_gateway() {
    let t = TestBbs::new();
    let ann = message::Destination::Email("ann@example.org".parse().unwrap());
    let sent = t.bbs("N7LEM").store(Personal, ann, "Hello", "body").unwrap();
    assert_eq!(sent, SendResult::NoGateway);
    assert_eq!(t.messages.message_count().unwrap(), 0);
}

/// A message composed here is queued for the partner it is addressed
/// for, not merely stored.
#[tokio::test]
async fn a_message_sent_here_is_queued_for_its_partner() {
    let t = TestBbs::new();
    let bbs = t.bbs("N7LEM");
    let partner = station::Id::try_from("W1AW").unwrap();
    assert_eq!(
        t.messages.pending_for_remote(&partner).unwrap(),
        [],
        "nothing is queued before the send"
    );

    let sent = bbs.store(Personal, to("W1AW", ""), "Hello", "body text").unwrap();
    assert_eq!(sent, SendResult::Saved(name("N7LEM/SENT/1")));
    bbs.mail.forward.route_pending().await.unwrap();

    assert_eq!(
        t.messages.pending_for_remote(&partner).unwrap(),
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
    let partner = station::Id::try_from("W1AW").unwrap();

    // Write straight to the store, as another producer might, without
    // telling the forward task.
    let id = seed(&t.messages, Personal, "N7LEM", "W1AW", "Unannounced", "body");
    assert_eq!(
        t.messages.pending_for_remote(&partner).unwrap(),
        [],
        "nothing is queued while nobody has looked"
    );

    assert_eq!(forward.route_pending().await.unwrap(), 1, "one to consider");
    assert_eq!(
        t.messages.pending_for_remote(&partner).unwrap(),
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
    let sent = t.bbs("N7LEM").store(Personal, to("N7LEM", ""), "To myself", "body").unwrap();
    assert_eq!(sent, SendResult::Saved(name("N7LEM/SENT/1")));
    assert_eq!(
        t.messages.pending_for_remote(&station::Id::try_from("W1AW").unwrap()).unwrap(),
        [],
        "a message for a local user goes to no partner"
    );
}

#[tokio::test]
async fn a_user_with_no_profile_is_shown_a_blank_one_and_none_is_made() {
    let t = TestBbs::new();
    let blank = user::Profile::new(&who("N7LEM"), messagesd::test_util::bbs::NOW);
    let shown = t.bbs("N7LEM").profile().await.unwrap();
    assert_eq!(shown.call.as_str(), "N7LEM");
    assert_eq!(shown, blank);
    assert_eq!(t.users.profiles.get(&who("N7LEM")).await.unwrap(), None);
}

async fn profile_after(line: &str) -> user::Profile {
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
}

#[tokio::test]
async fn qth_changes_the_location_in_the_profile() {
    assert_eq!(profile_after("QTH Seattle, WA").await.qth, "Seattle, WA");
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
        subject: Some("Re: a question".to_owned()),
    };
    bbs.store(Personal, to("K1ABC", ""), "a question", "body").unwrap();
    let nowhere: Option<Placed> = None;
    assert_eq!(
        bbs.reply_to(&name("K1ABC/1"), k1abc).await.unwrap(),
        Taken::Got((answer.clone(), nowhere.clone()))
    );

    bbs.store(Personal, to("K1ABC", ""), "Re: a question", "body").unwrap();
    assert_eq!(
        bbs.reply_to(&name("K1ABC/2"), k1abc).await.unwrap(),
        Taken::Got((answer, nowhere)),
        "a reply to a reply does not stack up Re:"
    );
}

#[tokio::test]
async fn a_reply_to_an_email_sender_goes_to_the_address_as_written() {
    let t = TestBbs::new();
    let from = "SMTP:john.wiseman@ntlworld.com";
    seed(&t.messages, Personal, from, "K1ABC", "hello", "body");
    let reply = t.bbs("K1ABC").reply_to(&name("K1ABC/1"), user("K1ABC")).await.unwrap();
    let Taken::Got((composing, None)) = reply else { panic!("{reply:?}") };
    assert_eq!(composing.dst.to_string(), "SMTP:john.wiseman@ntlworld.com");
}

#[tokio::test]
async fn a_copy_goes_to_another_station_word_for_word() {
    let t = TestBbs::new();
    let bbs = t.bbs("K1ABC");
    bbs.store(Personal, to("K1ABC", ""), "a notice", "the body\nof it").unwrap();

    let vk2dot = station::Id::parse("VK2DOT").unwrap();
    let copied = bbs.copy_to(&name("K1ABC/1"), &vk2dot, user("K1ABC")).unwrap();

    assert_eq!(copied, Taken::Got(SendResult::Saved(name("K1ABC/SENT/2"))));
    let all = selected(&bbs, &Selection::All);
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].header.dst, to("VK2DOT", ""));
    assert_eq!(all[1].header.subject, "a notice");
    assert_eq!(all[1].header.from.to_string(), "K1ABC", "a copy is sent by whoever copied it");
    assert_eq!(all[1].name, name("VK2DOT/1"));
    assert_eq!(read(&bbs, "VK2DOT/1").body, "the body\nof it");
}

#[tokio::test]
async fn the_bbs_stamps_and_ages_messages_by_the_clock_it_is_given() {
    let t = TestBbs::new();
    let now = messagesd::test_util::bbs::NOW;
    let bbs = t.bbs("K1ABC");
    let long_ago = now - jiff::SignedDuration::from_hours(24 * 40);
    let old = new_message(Personal, "W1AW", "K1ABC", "long ago", long_ago);
    let old = t.messages.create_message(old, "old").unwrap();
    bbs.store(Personal, to("K1ABC", ""), "today", "new").unwrap();

    let all = selected(&bbs, &Selection::All);
    assert_eq!(all[1].header.created, now, "stored at the clock's moment");
    let aged = selected(&bbs, &Selection::OlderThan(30));
    assert_eq!(aged.iter().map(|entry| entry.header.id).collect::<Vec<_>>(), [old]);
    read(&bbs, "K1ABC/1");
    let header = t.messages.get_header(old, Requester::Station).unwrap().unwrap();
    assert_eq!(header.read_at, Some(now), "read at the clock's moment");
}
