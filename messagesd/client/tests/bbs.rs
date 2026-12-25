// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use messagesd::test_util::{bbs as tests_support, served, served_with};
use messagesd_client::bbs::{
    Bbs, Composition, DeliverResult, KillResult, Mail, Outgoing, Read, SendResult, Taken,
    UnkillResult, prefixed,
};
use messagesd_client::message as message_store;
use urf::config::{MailConfig, MailFilterConfig};
use urf::mail::BbsConfig;
use urf::types::message::sequence::Name;
use urf::types::message::testing::{name, selected};
use urf::types::time::Clock;
use urf::types::{message, station, user};
use userd_client::{profile, wp};

fn test_stores() -> (message_store::Handle, profile::Handle, wp::Handle) {
    let messages = served().client.messages;
    let users = userd::test_util::served().client;
    (messages, users.profiles, users.wp)
}

fn test_config() -> BbsConfig {
    tests_support::bbs_config()
}

/// A BBS with a live forward task behind it, one partner
/// configured, and nothing to connect to.
///
/// The task is real, so a message is routed as it is in the daemon and
/// a test can ask the store what was queued.
fn test_bbs(call: &str) -> (Bbs, message_store::Handle) {
    test_bbs_as(call, false)
}

fn who(text: &str) -> station::Callsign {
    station::Callsign::of(text).unwrap()
}

fn test_bbs_as(call: &str, sysop: bool) -> (Bbs, message_store::Handle) {
    let t = tests_support::bbs(call, sysop, test_config());
    (t.bbs, t.messages)
}

#[tokio::test]
async fn a_held_message_is_noticed_to_sysop_or_to_the_station_callsign() {
    for (to_the_call, noticed) in [(false, "SYSOP"), (true, "N7LEM")] {
        let filters = MailFilterConfig { bad_words: vec!["spam".into()], ..Default::default() };
        let mail = MailConfig { filters, sys_messages_to_sysop: to_the_call, ..Default::default() };
        let t = tests_support::bbs_over(served_with(mail), "KZ2X", false, test_config());
        let bbs = t.bbs;

        let held = bbs
            .store(Outgoing::text(
                message::Type::Personal,
                urf::types::message::testing::station("VK2DOT", ""),
                "Offer",
                "cheap spam",
            ))
            .unwrap();

        assert!(
            matches!(held, SendResult::Held(ref sent) if sent.name == name("KZ2X.SENT/1")),
            "{held:?}"
        );
        assert_eq!(new_in(&bbs, "VK2DOT"), [] as [String; 0]);
        assert_eq!(new_in(&bbs, "KZ2X.SENT"), [] as [String; 0]);
        let notice = t
            .messages
            .get_header(message::Id(2), message_store::Requester::Station)
            .unwrap()
            .expect("a notice");
        assert_eq!(
            (notice.from, notice.dst, notice.subject.as_str()),
            (
                "SYSTEM".into(),
                urf::types::message::testing::station(noticed, ""),
                "Held message VK2DOT/1"
            )
        );
        assert_eq!(
            t.messages.read_body(message::Id(2), message_store::Requester::Station).unwrap(),
            "Held message VK2DOT/1: a hold filter matched\nFrom KZ2X to VK2DOT: Offer\n"
        );
    }
}

fn numbers(entries: &[message::Entry]) -> Vec<u32> {
    entries.iter().map(|entry| entry.header.id.0).collect()
}

fn names(entries: &[message::Entry]) -> Vec<String> {
    entries.iter().map(|entry| entry.name.to_string()).collect()
}

fn new_in(bbs: &Bbs, area: &str) -> Vec<String> {
    let new = message::Selection::And(
        Box::new(message::Selection::Area(area.into())),
        Box::new(message::Selection::New),
    );
    names(&bbs.select(&new).unwrap())
}

#[tokio::test]
async fn a_message_read_is_seen_and_stays_seen_in_a_later_session() {
    let (messages, profiles, _) = test_stores();
    let mail = || Mail {
        messages: messages.clone(),
        profiles: profiles.clone(),
        forward: tests_support::forward_for(&messages),
        config: test_config(),
        clock: Clock::fixed(tests_support::NOW),
    };
    let new = |bbs: &Bbs| numbers(&bbs.select(&message::Selection::New).unwrap());
    seed_message(&messages, message::Type::Bulletin, "W1AW", "WX", "", "Weather", "wx");
    seed_message(&messages, message::Type::Personal, "W1AW", "N7LEM", "", "Letter", "hi");
    seed_message(&messages, message::Type::Traffic, "W1AW", "N7LEM", "", "QTC 1", "tfc");
    seed_message(&messages, message::Type::Bulletin, "W1AW", "DX", "", "Spots", "dx");

    let first = Bbs::new(who("N7LEM"), false, mail());
    assert_eq!(new(&first), [1, 2, 3, 4]);
    assert_eq!(new(&first), [1, 2, 3, 4], "a listing marks nothing");
    for read in ["WX/1", "N7LEM/1", "N7LEM/2"] {
        assert!(matches!(first.read(&name(read)).unwrap(), Read::Message(_)), "{read}");
    }
    assert_eq!(new(&first), [4]);
    drop(first);

    assert_eq!(new(&Bbs::new(who("N7LEM"), false, mail())), [4]);
    assert_eq!(new(&Bbs::new(who("KZ2X"), false, mail())), [1, 4]);
}

#[tokio::test]
async fn a_message_is_seen_by_whoever_sent_it_and_new_to_whom_it_is_for() {
    let (messages, profiles, _) = test_stores();
    let mail = || Mail {
        messages: messages.clone(),
        profiles: profiles.clone(),
        forward: tests_support::forward_for(&messages),
        config: test_config(),
        clock: Clock::fixed(tests_support::NOW),
    };
    let new = |bbs: &Bbs| numbers(&bbs.select(&message::Selection::New).unwrap());
    let sender = Bbs::new(who("N7LEM"), false, mail());

    let sent = sender
        .store(Outgoing::text(
            message::Type::Personal,
            urf::types::message::testing::station("K1ABC", ""),
            "hello",
            "body",
        ))
        .unwrap();

    assert!(
        matches!(sent, SendResult::Saved(ref sent) if sent.name == name("N7LEM.SENT/1")),
        "{sent:?}"
    );
    assert_eq!(new(&sender), [] as [u32; 0]);
    for area in ["K1ABC", "N7LEM.SENT"] {
        assert_eq!(new_in(&sender, area), [] as [String; 0], "{area}");
    }
    assert_eq!(new(&Bbs::new(who("K1ABC"), false, mail())), [1]);
}

#[tokio::test]
async fn a_message_one_sends_to_oneself_is_new() {
    let (bbs, _store) = test_bbs("N7LEM");

    let sent = bbs
        .store(Outgoing::text(
            message::Type::Personal,
            urf::types::message::testing::station("N7LEM", ""),
            "note",
            "body",
        ))
        .unwrap();

    assert!(
        matches!(sent, SendResult::Saved(ref sent) if sent.name == name("N7LEM.SENT/1")),
        "{sent:?}"
    );
    assert_eq!(numbers(&bbs.select(&message::Selection::New).unwrap()), [1]);
    assert_eq!(new_in(&bbs, "N7LEM"), ["N7LEM/1"]);
    assert_eq!(new_in(&bbs, "N7LEM.SENT"), [] as [String; 0]);
}

#[tokio::test]
async fn a_bulletin_one_sends_is_new_to_others_and_not_to_oneself() {
    let t = tests_support::bbs("N7LEM", false, test_config());
    t.bbs
        .store(Outgoing::text(
            message::Type::Bulletin,
            urf::types::message::testing::station("WX", ""),
            "Rain",
            "wx",
        ))
        .unwrap();

    assert_eq!(new_in(&t.bbs, "WX"), [] as [String; 0]);
    assert_eq!(new_in(&t.bbs, "N7LEM.SENT"), [] as [String; 0]);
    let categories = t.messages.categories(Some(&who("N7LEM"))).unwrap();
    assert_eq!(categories.iter().map(|c| c.new).collect::<Vec<_>>(), [0]);
    let others = t.messages.categories(Some(&who("KZ2X"))).unwrap();
    assert_eq!(others.iter().map(|c| c.new).collect::<Vec<_>>(), [1]);
}

#[tokio::test]
async fn a_message_is_seen_in_the_area_it_is_read_in_and_no_other() {
    let (bbs, store) = test_bbs("N7LEM");
    seed_message(&store, message::Type::Personal, "N7LEM", "N7LEM", "", "Note", "one");
    seed_message(&store, message::Type::Personal, "N7LEM", "N7LEM", "", "Note", "two");
    let read = |text: &str| {
        let Read::Message(content) = bbs.read(&name(text)).unwrap() else { panic!("{text}") };
        (content.name, content.body)
    };

    assert_eq!(read("N7LEM.SENT/1"), (name("N7LEM.SENT/1"), "one".to_owned()));
    assert_eq!(new_in(&bbs, "N7LEM"), ["N7LEM/1", "N7LEM/2"]);
    assert_eq!(new_in(&bbs, "N7LEM.SENT"), ["N7LEM.SENT/2"]);

    assert_eq!(read("N7LEM/2"), (name("N7LEM/2"), "two".to_owned()));
    assert_eq!(new_in(&bbs, "N7LEM"), ["N7LEM/1"]);
    assert_eq!(new_in(&bbs, "N7LEM.SENT"), ["N7LEM.SENT/2"]);
}

#[tokio::test]
async fn nothing_is_found_in_the_sent_area_of_another_but_by_the_sysop() {
    let (bbs, store) = test_bbs("KZ2X");
    seed_message(&store, message::Type::Bulletin, "N7LEM", "WX", "", "Rain", "wx");
    let sent = name("N7LEM.SENT/1");
    assert_eq!(bbs.read(&sent).unwrap(), Read::NotFound);
    assert_eq!(bbs.under(&sent.clone().into()).unwrap(), []);
    assert!(matches!(bbs.read(&name("WX/1")).unwrap(), Read::Message(_)));

    let (sysop, store) = test_bbs_as("KZ2X", true);
    seed_message(&store, message::Type::Bulletin, "N7LEM", "WX", "", "Rain", "wx");
    assert!(matches!(sysop.read(&sent).unwrap(), Read::Message(_)));
    assert_eq!(names(&sysop.under(&sent.into()).unwrap()), ["N7LEM.SENT/1"]);
}

#[tokio::test]
async fn a_message_whose_body_is_not_shown_is_not_seen() {
    let (mut bbs, store) = test_bbs("N7LEM");
    let answered = seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "", "Weather", "wx");
    let copied = seed_message(&store, message::Type::Bulletin, "W1AW", "DX", "", "Spots", "dx");
    let killed = seed_message(&store, message::Type::Bulletin, "W1AW", "ALL", "", "Gone", "gone");
    seed_message(&store, message::Type::Personal, "W1AW", "K1ABC", "", "Hi", "hi");
    store.kill_message(killed, message_store::Requester::Station).unwrap();

    assert!(matches!(bbs.reply_to(answered).unwrap(), Taken::Got(_)));
    assert!(matches!(
        bbs.copy_to(copied, &station::Id::parse("VK2DOT").unwrap()).unwrap(),
        Taken::Got(_)
    ));
    assert!(matches!(bbs.read(&name("ALL/1")).unwrap(), Read::Message(_)));
    assert_eq!(bbs.read(&name("K1ABC/1")).unwrap(), Read::NotYours);
    store.unkill_message(killed, message_store::Requester::Station).unwrap();

    assert_eq!(
        numbers(&bbs.select(&message::Selection::Sequence(Name::seen())).unwrap()),
        [5],
        "only the copy that N7LEM sent"
    );
}

#[tokio::test]
async fn a_user_marks_the_messages_they_may_read_and_lists_the_sequences() {
    use message_store::{Sequence, SequenceMark};
    let (bbs, store) = test_bbs("N7LEM");
    seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "", "Rain", "wx");
    seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "", "Snow", "wx");
    seed_message(&store, message::Type::Personal, "W1AW", "K1ABC", "", "Theirs", "secret");
    let new = || numbers(&bbs.select(&message::Selection::New).unwrap());
    let todo: Name = "todo".parse().unwrap();
    let first = selected("WX/1");
    let all = message::Selection::All;

    assert_eq!(bbs.sequences().unwrap(), []);
    assert_eq!(bbs.mark(&Name::seen(), &all, SequenceMark::Add).unwrap(), 2);
    assert_eq!(new(), [] as [u32; 0]);
    assert_eq!(bbs.mark(&Name::seen(), &first, SequenceMark::Delete).unwrap(), 1);
    assert_eq!(new(), [1]);
    assert_eq!(bbs.mark(&todo, &all, SequenceMark::Add).unwrap(), 2);
    assert_eq!(new(), [1], "only seen says what is new");
    assert_eq!(
        bbs.sequences().unwrap(),
        [
            Sequence { area: "WX".into(), name: Name::seen(), members: 1 },
            Sequence { area: "WX".into(), name: todo, members: 2 },
        ]
    );
}

fn seed_message(
    store: &message_store::Handle,
    msg_type: message::Type,
    from: &str,
    to: &str,
    at: &str,
    subject: &str,
    body: &str,
) -> message::Id {
    let hdr = message::New {
        msg_type,
        from: from.into(),
        dst: urf::types::message::testing::station(to, at),
        subject: subject.to_string(),
        created: Timestamp::now(),
        ..Default::default()
    };
    store.create_message(hdr, body).unwrap()
}

// ── Constructor ──────────────────────────────────────────

#[tokio::test]
async fn new_uppercases_callsign() {
    let (bbs, _) = test_bbs("n7lem");
    assert_eq!(bbs.call(), "N7LEM");
}

#[tokio::test]
async fn a_sysop_is_whoever_the_caller_said_is_one() {
    let (bbs, _) = test_bbs_as("sysop", true);
    assert!(bbs.is_sysop());
}

#[tokio::test]
async fn non_sysop() {
    let (bbs, _) = test_bbs("N7LEM");
    assert!(!bbs.is_sysop());
}

// ── list_all ─────────────────────────────────────────────

#[tokio::test]
async fn list_all_empty() {
    let (bbs, _) = test_bbs("N7LEM");
    let entries = bbs.select(&message::Selection::All).unwrap();
    assert!(entries.is_empty());
}

#[tokio::test]
async fn list_all_returns_non_killed() {
    let (bbs, store) = test_bbs("N7LEM");
    seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "Hello", "hi");
    seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "", "Weather", "wx");

    let entries = bbs.select(&message::Selection::All).unwrap();
    assert_eq!(entries.len(), 2);
}

#[tokio::test]
async fn list_all_with_limit() {
    let (bbs, store) = test_bbs("N7LEM");
    for i in 0..5 {
        seed_message(
            &store,
            message::Type::Bulletin,
            "W1AW",
            "WX",
            "",
            &format!("msg {i}"),
            "body",
        );
    }
    let entries =
        bbs.select(&message::Selection::Last(3, Box::new(message::Selection::All))).unwrap();
    assert_eq!(entries.len(), 3);
    // Should return the LAST 3.
    assert_eq!(entries[0].header.subject, "msg 2");
}

// ── list_mine ────────────────────────────────────────────

#[tokio::test]
async fn list_mine_filters_by_user() {
    let (bbs, store) = test_bbs("N7LEM");
    seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "For me", "hi");
    seed_message(&store, message::Type::Personal, "W1AW", "K1ABC", "", "Not mine", "hi");

    let entries = bbs.select(&message::Selection::Mine).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].header.subject, "For me");
}

#[tokio::test]
async fn mail_reaches_the_operator_whatever_ssid_they_arrive_on() {
    let (bbs, store) = test_bbs("N7LEM-7");
    seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "For me", "hi");
    seed_message(&store, message::Type::Personal, "W1AW", "K1ABC", "", "Not mine", "hi");

    let entries = bbs.select(&message::Selection::Mine).unwrap();
    assert_eq!(
        entries.iter().map(|entry| entry.header.subject.as_str()).collect::<Vec<_>>(),
        ["For me"],
        "an SSID says which station an operator called from, not who they are"
    );
}

// ── read ─────────────────────────────────────────────────

#[tokio::test]
async fn read_message() {
    let (bbs, store) = test_bbs("N7LEM");
    seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "Hello", "body text");

    let Read::Message(content) = bbs.read(&name("N7LEM/1")).unwrap() else { panic!() };
    assert_eq!(content.header.subject, "Hello");
    assert_eq!(content.body, "body text");
}

#[tokio::test]
async fn read_nonexistent() {
    let (bbs, _) = test_bbs("N7LEM");
    assert_eq!(bbs.read(&name("N7LEM/999")).unwrap(), Read::NotFound);
}

#[tokio::test]
async fn someone_elses_personal_message_is_neither_shown_nor_listed() {
    let (bbs, store) = test_bbs("N7LEM");
    seed_message(&store, message::Type::Personal, "W1AW", "K1ABC", "", "Theirs", "secret");
    seed_message(&store, message::Type::Personal, "N7LEM", "K1ABC", "", "Mine out", "hi");
    seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "Mine in", "hi");
    seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "WW", "Weather", "wx");

    assert_eq!(bbs.read(&name("K1ABC/1")).unwrap(), Read::NotYours);
    let subjects = |entries: Vec<message::Entry>| {
        entries.into_iter().map(|entry| entry.header.subject).collect::<Vec<_>>()
    };
    assert_eq!(
        subjects(bbs.select(&message::Selection::All).unwrap()),
        ["Mine out", "Mine in", "Weather"]
    );
    assert_eq!(
        subjects(bbs.select(&message::Selection::To("K1ABC".into())).unwrap()),
        ["Mine out"]
    );
    assert_eq!(
        subjects(bbs.select(&message::Selection::From("W1AW".into())).unwrap()),
        ["Mine in", "Weather"]
    );
    assert_eq!(
        subjects(bbs.select(&message::Selection::At(message::At::new("WW").unwrap())).unwrap()),
        ["Weather"]
    );
}

#[tokio::test]
async fn the_sysop_reads_and_lists_everything() {
    let (bbs, store) = test_bbs_as("SYSOP", true);
    seed_message(&store, message::Type::Personal, "W1AW", "K1ABC", "", "Theirs", "secret");

    let Read::Message(content) = bbs.read(&name("K1ABC/1")).unwrap() else { panic!() };
    assert_eq!(content.body, "secret");
    assert_eq!(bbs.select(&message::Selection::All).unwrap().len(), 1);
    assert_eq!(bbs.select(&message::Selection::To("K1ABC".into())).unwrap().len(), 1);
}

#[tokio::test]
async fn read_personal_marks_read() {
    let (bbs, store) = test_bbs("N7LEM");
    let id = seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "Hello", "body");

    bbs.read(&name("N7LEM/1")).unwrap();
    let hdr = store.get_header(id, message_store::Requester::Station).unwrap().unwrap();
    assert!(hdr.read());
}

// ── kill ─────────────────────────────────────────────────

#[tokio::test]
async fn kill_own_message() {
    let (bbs, store) = test_bbs("N7LEM");
    let id = seed_message(&store, message::Type::Personal, "N7LEM", "W1AW", "", "Mine", "body");

    let result = bbs.kill(id).unwrap();
    assert!(matches!(result, KillResult::Killed));
}

#[tokio::test]
async fn another_operators_message_is_the_sysops_to_kill_and_not_ours() {
    let (bbs, store) = test_bbs("N7LEM");
    let id = seed_message(&store, message::Type::Personal, "VK2DOT", "W1AW", "", "Theirs", "body");
    assert!(matches!(bbs.kill(id).unwrap(), KillResult::NotYours));
    assert!(!store.get_header(id, message_store::Requester::Station).unwrap().unwrap().killed);

    let (sysop, store) = test_bbs_as("N7LEM", true);
    let id = seed_message(&store, message::Type::Personal, "VK2DOT", "W1AW", "", "Theirs", "body");
    assert!(matches!(sysop.kill(id).unwrap(), KillResult::Killed));
    assert!(store.get_header(id, message_store::Requester::Station).unwrap().unwrap().killed);
}

#[tokio::test]
async fn a_killed_message_is_listed_by_status_k_and_by_nothing_else() {
    let (sysop, store) = test_bbs_as("N7LEM", true);
    let kept = seed_message(&store, message::Type::Personal, "VK2DOT", "W1AW", "", "Kept", "body");
    let killed =
        seed_message(&store, message::Type::Personal, "VK2DOT", "W1AW", "", "Killed", "body");
    assert!(matches!(sysop.kill(killed).unwrap(), KillResult::Killed));

    let ids = |entries: Vec<message::Entry>| {
        entries.iter().map(|entry| entry.header.id).collect::<Vec<_>>()
    };
    assert_eq!(
        ids(sysop.select(&message::Selection::Status(message::Status::Killed)).unwrap()),
        vec![killed]
    );
    assert_eq!(ids(sysop.select(&message::Selection::All).unwrap()), vec![kept]);
}

#[tokio::test]
async fn a_killed_message_is_restored_by_its_owner_and_not_by_another() {
    let (bbs, store) = test_bbs("N7LEM");
    let mine = seed_message(&store, message::Type::Personal, "N7LEM", "W1AW", "", "Mine", "body");
    store.kill_message(mine, message_store::Requester::Station).unwrap();
    assert!(matches!(bbs.unkill(mine).unwrap(), UnkillResult::Unkilled));
    assert!(!store.get_header(mine, message_store::Requester::Station).unwrap().unwrap().killed);

    let theirs =
        seed_message(&store, message::Type::Personal, "VK2DOT", "W1AW", "", "Theirs", "body");
    store.kill_message(theirs, message_store::Requester::Station).unwrap();
    assert!(matches!(bbs.unkill(theirs).unwrap(), UnkillResult::NotYours));
    assert!(store.get_header(theirs, message_store::Requester::Station).unwrap().unwrap().killed);
}

#[tokio::test]
async fn traffic_is_delivered_by_its_addressee_and_nothing_else_is() {
    let (bbs, store) = test_bbs("N7LEM");
    let traffic =
        seed_message(&store, message::Type::Traffic, "W1AW", "N7LEM", "", "QTC 1", "body");
    assert!(matches!(bbs.deliver(traffic).unwrap(), DeliverResult::Delivered));
    assert!(
        store.get_header(traffic, message_store::Requester::Station).unwrap().unwrap().delivered
    );

    let personal = seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "Hi", "body");
    assert!(matches!(bbs.deliver(personal).unwrap(), DeliverResult::NotTraffic));

    let others =
        seed_message(&store, message::Type::Traffic, "W1AW", "VK2DOT", "", "QTC 2", "body");
    assert!(matches!(bbs.deliver(others).unwrap(), DeliverResult::NotYours));
    assert!(
        !store.get_header(others, message_store::Requester::Station).unwrap().unwrap().delivered
    );
}
// ── send ─────────────────────────────────────────────────

#[tokio::test]
async fn send_personal_accepted() {
    let (bbs, _) = test_bbs("N7LEM");
    let result = bbs
        .store(Outgoing::text(
            message::Type::Personal,
            urf::types::message::testing::station("W1AW", ""),
            "Hello",
            "body text",
        ))
        .unwrap();
    assert!(matches!(result, SendResult::Saved(_)));
}

#[tokio::test]
async fn send_rejected_by_filter() {
    let filters = MailFilterConfig { rej_to: vec!["BANNED".to_string()], ..Default::default() };
    let mail = served_with(MailConfig { filters, ..Default::default() });
    let bbs = tests_support::bbs_over(mail, "N7LEM", false, test_config()).bbs;

    let result = bbs
        .store(Outgoing::text(
            message::Type::Personal,
            urf::types::message::testing::station("BANNED", ""),
            "Hello",
            "body",
        ))
        .unwrap();
    assert!(matches!(result, SendResult::Rejected));
}

#[tokio::test]
async fn send_held_by_filter() {
    let filters = MailFilterConfig { hold_to: vec!["SUSPECT".to_string()], ..Default::default() };
    let mail = served_with(MailConfig { filters, ..Default::default() });
    let bbs = tests_support::bbs_over(mail, "N7LEM", false, test_config()).bbs;

    let result = bbs
        .store(Outgoing::text(
            message::Type::Personal,
            urf::types::message::testing::station("SUSPECT", ""),
            "Hello",
            "body",
        ))
        .unwrap();
    assert!(matches!(result, SendResult::Held(_)));
}

/// A message composed here is queued for the partner it is addressed
/// for, not merely stored.
#[tokio::test]
async fn a_message_sent_here_is_queued_for_its_partner() {
    let (bbs, store) = test_bbs("N7LEM");
    let partner = urf::types::station::Id::try_from("W1AW").unwrap();
    assert!(
        store.pending_for_remote(&partner).unwrap().is_empty(),
        "nothing is queued before the send"
    );

    let result = bbs
        .store(Outgoing::text(
            message::Type::Personal,
            urf::types::message::testing::station("W1AW", ""),
            "Hello",
            "body text",
        ))
        .unwrap();
    let SendResult::Saved(sent) = result else {
        panic!("expected the message to be saved, got {result:?}");
    };
    bbs.forward().route_pending().await.unwrap();

    assert_eq!(
        store.pending_for_remote(&partner).unwrap(),
        vec![sent.header.id],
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
    let (messages, _, _) = test_stores();
    let forward = tests_support::forward_for(&messages);
    let partner = urf::types::station::Id::try_from("W1AW").unwrap();

    // Write straight to the store, as another producer might, without
    // telling the forward task.
    let id = seed_message(
        &messages,
        message::Type::Personal,
        "N7LEM",
        "W1AW",
        "",
        "Unannounced",
        "body",
    );
    assert!(
        messages.pending_for_remote(&partner).unwrap().is_empty(),
        "nothing is queued while nobody has looked"
    );

    assert_eq!(forward.route_pending().await.unwrap(), 1, "one to consider");
    assert_eq!(
        messages.pending_for_remote(&partner).unwrap(),
        vec![id],
        "the scan found it and queued it"
    );

    // A second scan does not consider it again.
    assert_eq!(forward.route_pending().await.unwrap(), 0);
}

/// A message for a local user is stored and is queued for no partner.
#[tokio::test]
async fn a_message_for_a_local_user_is_queued_for_no_one() {
    let (bbs, store) = test_bbs("N7LEM");
    let partner = urf::types::station::Id::try_from("W1AW").unwrap();

    let result = bbs
        .store(Outgoing::text(
            message::Type::Personal,
            urf::types::message::testing::station("N7LEM", ""),
            "To myself",
            "body",
        ))
        .unwrap();
    assert!(matches!(result, SendResult::Saved(_)));
    assert!(
        store.pending_for_remote(&partner).unwrap().is_empty(),
        "a message for a local user goes to no partner"
    );
}

// ── count_new ────────────────────────────────────────────

#[tokio::test]
async fn count_new_messages() {
    let (bbs, store) = test_bbs("N7LEM");
    seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "Unread", "body");

    let count = bbs.count_new().unwrap();
    assert_eq!(count, 1);
}

// ── message_count ────────────────────────────────────────

#[tokio::test]
async fn message_count() {
    let (bbs, store) = test_bbs("N7LEM");
    seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "Hello", "body");
    seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "", "Weather", "body");

    assert_eq!(bbs.message_count().unwrap(), 2);
}

// ── list_bulletins ───────────────────────────────────────

#[tokio::test]
async fn list_bulletins_by_category() {
    let (bbs, store) = test_bbs("N7LEM");
    seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "", "Rain", "body");
    seed_message(&store, message::Type::Bulletin, "W1AW", "DX", "", "DX spot", "body");

    let entries = bbs.select(&message::Selection::Bulletins(Some("WX".into()))).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].header.subject, "Rain");
}

// ── list_from ────────────────────────────────────────────

#[tokio::test]
async fn list_from_filters_by_sender() {
    let (bbs, store) = test_bbs("N7LEM");
    seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "From W1AW", "body");
    seed_message(&store, message::Type::Personal, "K1ABC", "N7LEM", "", "From K1ABC", "body");

    let entries = bbs.select(&message::Selection::From("W1AW".into())).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].header.from.to_string(), "W1AW");
}

// ── list_to ──────────────────────────────────────────────

#[tokio::test]
async fn list_to_filters_by_recipient() {
    let (bbs, store) = test_bbs("N7LEM");
    seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "To me", "body");
    seed_message(&store, message::Type::Personal, "W1AW", "K1ABC", "", "To them", "body");

    let entries = bbs.select(&message::Selection::To("N7LEM".into())).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].header.subject, "To me");
}

// ── list_at_bbs ──────────────────────────────────────────

#[tokio::test]
async fn list_at_bbs() {
    let (bbs, store) = test_bbs("N7LEM");
    seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "NOAM", "At NOAM", "body");
    seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "EUR", "At EUR", "body");

    let entries = bbs.select(&message::Selection::At(message::At::new("NOAM").unwrap())).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].header.subject, "At NOAM");
}

// ── profile operations ───────────────────────────────────

#[tokio::test]
async fn view_profile() {
    let (bbs, _) = test_bbs("N7LEM");
    let profile = bbs.view_profile().unwrap();
    assert_eq!(profile.call.as_str(), "N7LEM");
}

#[tokio::test]
async fn a_user_with_no_profile_is_shown_a_blank_one_and_none_is_made() {
    let (messages, profiles, _) = test_stores();
    let bbs = Bbs::new(
        who("N7LEM"),
        false,
        Mail {
            messages: messages.clone(),
            profiles: profiles.clone(),
            forward: tests_support::forward_for(&messages),
            config: test_config(),
            clock: Clock::fixed(tests_support::NOW),
        },
    );
    assert_eq!(bbs.view_profile().unwrap(), user::Profile::new(&who("N7LEM"), tests_support::NOW));
    assert_eq!(profiles.get(&who("N7LEM")).unwrap(), None);
}

#[tokio::test]
async fn set_name() {
    let (bbs, _) = test_bbs("N7LEM");
    bbs.set_name("Dan Cross").unwrap();
    let profile = bbs.view_profile().unwrap();
    assert_eq!(profile.name, "Dan Cross");
}

#[tokio::test]
async fn set_homebbs() {
    let (bbs, _) = test_bbs("N7LEM");
    bbs.set_homebbs(&message::At::new("N7LEM.#WA.USA.NOAM").unwrap()).unwrap();
    let profile = bbs.view_profile().unwrap();
    assert_eq!(profile.homebbs, message::At::new("N7LEM.#WA.USA.NOAM"));
}

#[tokio::test]
async fn the_home_bbs_a_user_sets_is_kept_while_the_white_pages_are_not_broadcast() {
    let (messages, profiles, wp) = test_stores();
    let bbs = Bbs::new(
        who("N7LEM"),
        false,
        Mail {
            messages: messages.clone(),
            profiles: profiles.clone(),
            forward: tests_support::forward_for(&messages),
            config: test_config(),
            clock: Clock::fixed(tests_support::NOW),
        },
    );
    bbs.set_homebbs(&message::At::new("N7LEM.#WA.USA.NOAM").unwrap()).unwrap();
    assert_eq!(wp.lookup_homebbs(&who("N7LEM")).unwrap(), message::At::new("N7LEM.#WA.USA.NOAM"));
}

#[tokio::test]
async fn set_qth() {
    let (bbs, _) = test_bbs("N7LEM");
    bbs.set_qth("Seattle, WA").unwrap();
    let profile = bbs.view_profile().unwrap();
    assert_eq!(profile.qth, "Seattle, WA");
}

#[tokio::test]
async fn set_zip() {
    let (bbs, _) = test_bbs("N7LEM");
    bbs.set_zip("98101").unwrap();
    let profile = bbs.view_profile().unwrap();
    assert_eq!(profile.zip, "98101");
}

#[tokio::test]
async fn the_bbs_names_each_bulletin_category_and_how_much_is_in_it() {
    let (bbs, messages) = test_bbs("K1ABC");
    for (to, subject) in
        [("ALL", "a notice"), ("ALL", "another notice"), ("SALE", "a radio"), ("NOAM", "a net")]
    {
        seed_message(&messages, message::Type::Bulletin, "W1AW", to, "", subject, "body");
    }
    seed_message(&messages, message::Type::Personal, "W1AW", "K1ABC", "", "hello", "body");

    assert!(matches!(bbs.read(&name("ALL/1")).unwrap(), Read::Message(_)));

    assert_eq!(
        bbs.categories().unwrap(),
        [("ALL", 2, 1, 1, 2), ("NOAM", 1, 1, 1, 1), ("SALE", 1, 1, 1, 1)].map(
            |(name, count, new, low, high)| message_store::Category {
                name: name.into(),
                count,
                new,
                low: message::Number::new(low).unwrap(),
                high: message::Number::new(high).unwrap(),
            }
        ),
        "categories come in order, personal mail is not one of them"
    );
}

#[tokio::test]
async fn a_reversed_listing_shows_the_newest_first() {
    let (bbs, _messages) = test_bbs("K1ABC");
    for subject in ["first", "second", "third"] {
        bbs.store(Outgoing::text(
            message::Type::Personal,
            urf::types::message::testing::station("K1ABC", ""),
            subject,
            "body",
        ))
        .unwrap();
    }
    let forwards: Vec<String> = bbs
        .select(&message::Selection::All)
        .unwrap()
        .into_iter()
        .map(|entry| entry.header.subject)
        .collect();
    assert_eq!(forwards, ["first", "second", "third"]);

    let backwards: Vec<String> = bbs
        .select(&message::Selection::Reversed(Box::new(message::Selection::All)))
        .unwrap()
        .into_iter()
        .map(|entry| entry.header.subject)
        .collect();
    assert_eq!(backwards, ["third", "second", "first"]);
}

#[tokio::test]
async fn a_reply_goes_back_to_whoever_sent_it_under_the_same_subject() {
    let (mut bbs, _messages) = test_bbs("K1ABC");
    bbs.store(Outgoing::text(
        message::Type::Personal,
        urf::types::message::testing::station("K1ABC", ""),
        "a question",
        "body",
    ))
    .unwrap();
    let sent = bbs.select(&message::Selection::All).unwrap();
    let id = sent[0].header.id;

    let Taken::Got((composing, None)) = bbs.reply_to(id).unwrap() else {
        panic!("the message is there")
    };
    assert_eq!(
        composing,
        Composition {
            kind: message::Type::Personal,
            dst: urf::types::message::testing::station("K1ABC", ""),
            subject: Some("Re: a question".to_owned()),
        }
    );

    bbs.store(Outgoing::text(
        message::Type::Personal,
        urf::types::message::testing::station("K1ABC", ""),
        "Re: a question",
        "body",
    ))
    .unwrap();
    let again = bbs.select(&message::Selection::All).unwrap();
    let Taken::Got((replied, None)) = bbs.reply_to(again[1].header.id).unwrap() else {
        panic!("there too")
    };
    assert_eq!(
        replied.subject,
        Some("Re: a question".to_owned()),
        "a reply to a reply does not stack up Re:"
    );
}

#[tokio::test]
async fn a_reply_to_an_email_sender_goes_to_the_address_as_written() {
    let (mut bbs, messages) = test_bbs("K1ABC");
    let from = "SMTP:john.wiseman@ntlworld.com";
    let header = urf::types::message::testing::new_message(
        message::Type::Personal,
        from,
        "K1ABC",
        "hello",
        tests_support::NOW,
    );
    let id = messages.create_message(header, "body").unwrap();

    let Taken::Got((composing, None)) = bbs.reply_to(id).unwrap() else {
        panic!("the message is there")
    };
    assert_eq!(composing.dst.to_string(), from);
}

#[tokio::test]
async fn a_copy_goes_to_another_station_word_for_word() {
    let (bbs, _messages) = test_bbs("K1ABC");
    bbs.store(Outgoing::text(
        message::Type::Personal,
        urf::types::message::testing::station("K1ABC", ""),
        "a notice",
        "the body\nof it",
    ))
    .unwrap();
    let id = bbs.select(&message::Selection::All).unwrap()[0].header.id;

    bbs.copy_to(id, &station::Id::parse("VK2DOT").unwrap()).unwrap();

    let all = bbs.select(&message::Selection::All).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].header.dst, urf::types::message::testing::station("VK2DOT", ""));
    assert_eq!(all[1].header.subject, "a notice");
    assert_eq!(all[1].header.from.to_string(), "K1ABC", "a copy is sent by whoever copied it");
    let Read::Message(read) = bbs.read(&all[1].name).unwrap() else {
        panic!("a copy is a message")
    };
    assert_eq!(read.body, "the body\nof it");
}

#[tokio::test]
async fn the_directory_answers_by_callsign_by_home_bbs_and_by_area() {
    use urf::types::user::Query;
    let (messages, profiles, wp) = test_stores();
    let known = |call: &str, homebbs: &str, zip: &str| {
        wp.update(
            &station::Callsign::new(call).unwrap(),
            urf::types::wp::Type::User,
            &urf::types::wp::UpdateInfo {
                homebbs: message::At::new(homebbs),
                zip: Some(zip.into()),
                ..Default::default()
            },
            jiff::Timestamp::UNIX_EPOCH,
        )
        .unwrap();
    };
    known("K1ABC", "W1AW.CT.USA.NOAM", "06111");
    known("N7LEM", "W1AW.CT.USA.NOAM", "98101");
    known("VK2DOT", "VK2AAA.NSW.AUS.OC", "2000");

    let forward = tests_support::forward_for(&messages);
    let bbs = Bbs::new(
        who("K1ABC"),
        false,
        Mail {
            messages,
            profiles,
            forward,
            config: test_config(),
            clock: Clock::fixed(tests_support::NOW),
        },
    );

    let calls = |found: Vec<user::Known>| -> Vec<String> {
        found.into_iter().map(|k| k.call.to_string()).collect()
    };
    assert_eq!(
        wp.lookup(&station::Callsign::new("K1ABC").unwrap()).unwrap().unwrap().first_zip,
        "06111"
    );
    assert!(wp.lookup(&station::Callsign::new("K9ZZZ").unwrap()).unwrap().is_none());
    assert_eq!(
        calls(
            bbs.known_by(&Query::HomeBbs(message::At::new("W1AW.CT.USA.NOAM").unwrap())).unwrap()
        ),
        ["K1ABC", "N7LEM"],
        "the whole home BBS names the stations at it"
    );
    assert_eq!(
        calls(bbs.known_by(&Query::HomeBbs(message::At::new("W1AW").unwrap())).unwrap()),
        ["K1ABC", "N7LEM"],
        "and so does the BBS callsign alone"
    );
    assert!(
        bbs.known_by(&Query::HomeBbs(message::At::new("USA.NOAM").unwrap())).unwrap().is_empty(),
        "an area is not a home BBS: /AT asks for one BBS"
    );
    assert_eq!(
        calls(bbs.known_by(&Query::Area("USA.NOAM".into())).unwrap()),
        ["K1ABC", "N7LEM"],
        "/HOME asks for an area"
    );
    assert_eq!(
        calls(bbs.known_by(&Query::Area("OC".into())).unwrap()),
        ["VK2DOT"],
        "a continent is an area like any other"
    );
    assert_eq!(calls(bbs.known_by(&Query::Zip("2000".into())).unwrap()), ["VK2DOT"]);
    assert!(bbs.known_by(&Query::Zip("99999".into())).unwrap().is_empty());
}

#[tokio::test]
async fn the_directory_answers_from_profiles_before_the_white_pages() {
    use urf::types::user::Query;
    let (messages, profiles, _) = test_stores();
    let forward = tests_support::forward_for(&messages);
    let bbs = Bbs::new(
        who("K1ABC"),
        false,
        Mail {
            messages,
            profiles,
            forward,
            config: test_config(),
            clock: Clock::fixed(tests_support::NOW),
        },
    );
    bbs.set_homebbs(&message::At::new("KZ2X").unwrap()).unwrap();
    bbs.set_name("Dan").unwrap();

    let found = bbs.known_by(&Query::HomeBbs(message::At::new("KZ2X").unwrap())).unwrap();
    assert_eq!(found.len(), 1, "the station said so itself: {found:?}");
    assert_eq!(found[0].call.as_str(), "K1ABC");
    assert_eq!(
        found[0].name,
        Some(user::Said { value: "Dan".to_owned(), source: user::Source::Profile })
    );
    assert_eq!(bbs.known(&who("K1ABC")).unwrap().as_ref(), Some(&found[0]));
}

#[tokio::test]
async fn the_bbs_stamps_and_ages_messages_by_the_clock_it_is_given() {
    let (bbs, messages) = test_bbs("K1ABC");
    let old = messages
        .create_message(
            message::New {
                msg_type: message::Type::Personal,
                from: "W1AW".into(),
                dst: urf::types::message::testing::station("K1ABC", ""),
                subject: "long ago".into(),
                created: tests_support::NOW - jiff::SignedDuration::from_hours(24 * 40),
                ..Default::default()
            },
            "old",
        )
        .unwrap();
    bbs.store(Outgoing::text(
        message::Type::Personal,
        urf::types::message::testing::station("K1ABC", ""),
        "today",
        "new",
    ))
    .unwrap();

    let all = bbs.select(&message::Selection::All).unwrap();
    assert_eq!(all[1].header.created, tests_support::NOW, "stored at the clock's moment");
    let aged: Vec<_> = bbs
        .select(&message::Selection::OlderThan(30))
        .unwrap()
        .iter()
        .map(|entry| entry.header.id)
        .collect();
    assert_eq!(aged, [old]);
    assert!(matches!(bbs.read(&name("K1ABC/1")).unwrap(), Read::Message(_)));
    assert_eq!(
        messages.get_header(old, message_store::Requester::Station).unwrap().unwrap().read_at,
        Some(tests_support::NOW),
        "read at the clock's moment"
    );
}

#[test]
fn a_subject_is_prefixed_once_whatever_the_case() {
    assert_eq!(prefixed("Hello", "Re:"), "Re: Hello");
    assert_eq!(prefixed("re: Hello", "Re:"), "re: Hello");
    assert_eq!(prefixed("RE:", "Re:"), "RE:");
    assert_eq!(prefixed("Re", "Re:"), "Re: Re");
    assert_eq!(prefixed("Fw: Hello", "FW:"), "Fw: Hello");
    assert_eq!(prefixed("Re: Hello", "FW:"), "FW: Re: Hello");
}

#[tokio::test]
async fn the_messages_under_some_numbers_are_found_killed_or_not_whoever_they_are_for() {
    let (bbs, store) = test_bbs("N7LEM");
    for subject in ["One", "Two", "Three"] {
        seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "", subject, "wx");
    }
    seed_message(&store, message::Type::Personal, "W1AW", "K1ABC", "", "Theirs", "secret");
    store.kill_message(message::Id(2), message_store::Requester::Station).unwrap();
    let under = |text: &str| -> Vec<String> {
        let message::Selection::Numbered(numbered) = selected(text) else { panic!("{text}") };
        let found = bbs.under(&numbered[0]).unwrap();
        found.iter().map(|entry| entry.header.subject.clone()).collect()
    };
    assert_eq!(under("WX/1-3"), ["One", "Two", "Three"]);
    assert_eq!(under("K1ABC/1"), ["Theirs"]);
    assert_eq!(under("WX/4"), [] as [String; 0]);
}
