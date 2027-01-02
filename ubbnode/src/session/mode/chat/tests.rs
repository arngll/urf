// SPDX-License-Identifier: ISC

use bstr::{BString, ByteSlice};
use bytes::Bytes;
use chatd_client::conference::{Address, Attributes, Conference, Event, Kind, Member, Node, Topic};
use chatd_client::test_util::Asked;
use urf::station;
use urf_term::Typed;

use super::{ChatMode, Joining};
use crate::session::Proven;
use crate::session::State;
use crate::session::mock_io::MockIo;
use crate::session::mode::Leave;
use crate::session::mode::Mode;
use crate::session::mode::conference_tests::{asked, down, here, me, said, shown};
use crate::session::mode::relay::{self, Relay, Then};
use crate::test_util::FIVE_MINUTES;

fn id(text: &str) -> station::Id {
    text.parse().unwrap()
}

fn general() -> Topic {
    Topic::Chat(chatd_client::chat::Topic::default())
}

fn hiram() -> Attributes {
    Attributes { name: "Hiram".into(), qth: "Hartford".into(), personal: BString::default() }
}

#[tokio::test]
async fn a_caller_joins_hears_and_says_in_bpq_form() {
    let (conferences, mut fake) = chatd_client::test_util::fake_conferences().await;
    fake.members(vec![me("W1AW", "Hiram"), here("KZ2X", "Dan")]);
    let joining = Joining {
        caller: id("W1AW"),
        attributes: hiram(),
        greeting: "Hello W1AW, welcome to N7LEM chat\nType /H for help\n".into(),
    };
    let mut mode = ChatMode::join(conferences, joining).await.unwrap();
    assert_eq!(asked(&mut fake).await, Asked::Join { topic: general(), attributes: hiram() });

    let mut io = MockIo::new();
    let feed = io.feed();
    let written = io.output_handle();
    let mut tty = io.take_tty();
    let running = tokio::spawn(async move {
        let mut state = State::new(
            id("W1AW"),
            Proven::Nothing,
            id("N7LEM"),
            userd::test_util::sessions(),
            FIVE_MINUTES,
        );
        let left = mode.run(&mut tty, &mut state).await;
        (left, mode)
    });

    shown(&written, "  KZ2X\n").await;
    feed.send(Bytes::from_static(b"hello all\r")).await.unwrap();
    assert_eq!(
        asked(&mut fake).await,
        Asked::Say { topic: general(), kind: Kind::Line, text: "hello all".into(), to: None }
    );
    fake.publish(&down(said(&general(), me("W1AW", "Hiram"), "hello all", None))).await;
    fake.publish(&down(said(&general(), here("KZ2X", "Dan"), "hi Hiram", None))).await;
    shown(&written, "KZ2X: hi Hiram\n").await;
    feed.send(Bytes::from_static(b"/S KZ2X see you\r")).await.unwrap();
    assert_eq!(
        asked(&mut fake).await,
        Asked::Say {
            topic: general(),
            kind: Kind::Line,
            text: "see you".into(),
            to: Some("KZ2X".into())
        }
    );
    let private = down(said(&general(), here("KZ2X", "Dan"), "bye now", Some("W1AW")));
    fake.tell(&Address::Station("W1AW".into()), &private).await;
    let all = shown(&written, "*** Private from KZ2X: bye now\n").await;
    feed.send(Bytes::from_static(b"/B\r")).await.unwrap();
    let (left, _mode) = running.await.unwrap();
    assert_eq!(left, Some(Leave::Back));
    assert_eq!(asked(&mut fake).await, Asked::Leave { topic: general() });
    assert_eq!(
        all,
        "Hello W1AW, welcome to N7LEM chat\nType /H for help\nUsers:\n  W1AW\n  KZ2X\n\
         KZ2X: hi Hiram\nPrivate to KZ2X: see you\n*** Private from KZ2X: bye now\n"
    );
}

#[tokio::test]
async fn what_is_typed_and_what_is_heard_are_octets() {
    let (conferences, mut fake) = chatd_client::test_util::fake_conferences().await;
    let joining = Joining { caller: id("W1AW"), attributes: hiram(), greeting: String::new() };
    let mut mode = ChatMode::join(conferences, joining).await.unwrap();
    asked(&mut fake).await;
    let french = Topic::Chat(chatd_client::chat::Topic::new(b"Fran\xE7ais"));

    mode.typed(b" Tr\xE8s bien\x85".into()).await.unwrap();
    let text = b" Tr\xE8s bien\x85".into();
    let said_here = Asked::Say { topic: general(), kind: Kind::Line, text, to: None };
    assert_eq!(asked(&mut fake).await, said_here);
    assert_eq!(typed(&mut mode, b"/N Andr\xE9").await, b"Name set to: Andr\xE9\n");
    let andre = Attributes { name: b"Andr\xE9".into(), ..hiram() };
    assert_eq!(
        asked(&mut fake).await,
        Asked::Update { topic: general(), attributes: andre.clone() }
    );
    fake.members(vec![here("KZ2X", "Dan")]);
    assert_eq!(
        typed(&mut mode, b"/T Fran\xE7ais").await,
        b"Topic changed to: Fran\xE7ais\nUsers in topic Fran\xE7ais:\n  KZ2X\n"
    );
    assert_eq!(asked(&mut fake).await, Asked::Join { topic: french.clone(), attributes: andre });

    let mut heard = |event| mode.heard(&down(event)).unwrap();
    let line = said(&french, here("KZ2X", "Dan"), b"\xC0 bient\xF4t", None);
    assert_eq!(heard(line), b"KZ2X: \xC0 bient\xF4t\n");
    let by = here("KZ2X", "Dan");
    let set = Event::TopicSet { topic: french.clone(), by, text: b"\xC0 table".into() };
    assert_eq!(heard(set), b"*** KZ2X set the topic: \xC0 table\n");
}

async fn typed(mode: &mut ChatMode, line: &[u8]) -> BString {
    match mode.typed(line.into()).await {
        Ok(Then::Show(Some(shown))) => shown,
        _ => panic!("{:?} shows something", line.as_bstr()),
    }
}

#[tokio::test]
async fn a_line_too_long_is_not_said_and_the_caller_stays() {
    let (conferences, mut fake) = chatd_client::test_util::fake_conferences().await;
    let joining = Joining { caller: id("W1AW"), attributes: hiram(), greeting: String::new() };
    let mut mode = ChatMode::join(conferences, joining).await.unwrap();
    assert_eq!(asked(&mut fake).await, Asked::Join { topic: general(), attributes: hiram() });

    let long = "x".repeat(5000);
    let mut io = MockIo::with_input(vec![long.as_str(), "hello all", "/B"]);
    let mut state = State::new(
        id("W1AW"),
        Proven::Nothing,
        id("N7LEM"),
        userd::test_util::sessions(),
        FIVE_MINUTES,
    );
    assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
    assert_eq!(
        asked(&mut fake).await,
        Asked::Say { topic: general(), kind: Kind::Line, text: "hello all".into(), to: None }
    );
    assert_eq!(
        io.take_output().await,
        ["Users:\n", "*** That line is too long and was not taken.\n"]
    );
}

#[tokio::test]
async fn ctrl_c_is_said_with_the_line_it_was_typed_in() {
    let (conferences, mut fake) = chatd_client::test_util::fake_conferences().await;
    let joining = Joining { caller: id("W1AW"), attributes: hiram(), greeting: String::new() };
    let mut mode = ChatMode::join(conferences, joining).await.unwrap();
    assert_eq!(asked(&mut fake).await, Asked::Join { topic: general(), attributes: hiram() });

    let mut io = MockIo::with_input(vec!["hello\x03 all", "/B"]);
    let mut state = State::new(
        id("W1AW"),
        Proven::Nothing,
        id("N7LEM"),
        userd::test_util::sessions(),
        FIVE_MINUTES,
    );
    assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
    let text = "hello\x03 all".into();
    assert_eq!(
        asked(&mut fake).await,
        Asked::Say { topic: general(), kind: Kind::Line, text, to: None }
    );
}

#[tokio::test]
async fn a_private_line_reaches_a_caller_from_any_topic_and_a_public_one_only_from_theirs() {
    let (conferences, _fake) = chatd_client::test_util::fake_conferences().await;
    let joining = Joining { caller: id("W1AW"), attributes: hiram(), greeting: String::new() };
    let mut mode = ChatMode::join(conferences, joining).await.unwrap();
    let dx = Topic::Chat(chatd_client::chat::Topic::new("DX"));
    let mut heard = |to| mode.heard(&down(said(&dx, here("KZ2X", "Dan"), "psst", to)));
    assert_eq!(heard(Some("hiram")), Some("*** Private from KZ2X: psst\n".into()));
    assert_eq!(heard(None), None);
}

#[tokio::test]
async fn another_session_of_the_callers_address_is_shown_as_anyone_else_is() {
    let (conferences, _fake) = chatd_client::test_util::fake_conferences().await;
    let joining = Joining { caller: id("W1AW"), attributes: hiram(), greeting: String::new() };
    let mut mode = ChatMode::join(conferences, joining).await.unwrap();
    let mut heard = |event: Event| mode.heard(&down(event));
    let line = |from, to| said(&general(), from, "hello", to);

    let arrived = |member| Event::Arrived { topic: general(), member };
    assert_eq!(heard(arrived(me("W1AW", "Hiram"))), None);
    assert_eq!(
        heard(arrived(here("W1AW", "Hiram"))),
        Some("*** W1AW has joined the chat\n".into())
    );
    assert_eq!(heard(line(me("W1AW", "Hiram"), None)), None);
    assert_eq!(heard(line(here("W1AW", "Hiram"), None)), Some("W1AW: hello\n".into()));
    assert_eq!(heard(line(me("W1AW", "Hiram"), Some("W1AW"))), None);
    assert_eq!(
        heard(line(here("W1AW", "Hiram"), Some("W1AW"))),
        Some("*** Private from W1AW: hello\n".into())
    );
    assert_eq!(
        heard(line(here("W1AW", "Hiram"), Some("KZ2X"))),
        None,
        "what the other session says to somebody else"
    );
    let departed = |member| Event::Departed { topic: general(), member };
    assert_eq!(heard(departed(here("W1AW", "Hiram"))), Some("*** W1AW has left the chat\n".into()));
}

#[tokio::test]
async fn a_user_of_another_node_is_shown_with_the_node_when_they_join_and_leave() {
    let (conferences, _fake) = chatd_client::test_util::fake_conferences().await;
    let joining = Joining { caller: id("KZ2X"), attributes: hiram(), greeting: String::new() };
    let mut mode = ChatMode::join(conferences, joining).await.unwrap();
    let member = Member { node: Node::Remote("VK2DOT".into()), ..here("W1AW", "Hiram") };
    let arrived = Event::Arrived { topic: general(), member: member.clone() };
    assert_eq!(mode.heard(&down(arrived)), Some("*** W1AW (VK2DOT) has joined the chat\n".into()));
    let departed = Event::Departed { topic: general(), member };
    assert_eq!(mode.heard(&down(departed)), Some("*** W1AW (VK2DOT) has left the chat\n".into()));
}

#[tokio::test]
async fn a_caller_who_said_bye_is_joined_again_when_they_come_back() {
    let (conferences, mut fake) = chatd_client::test_util::fake_conferences().await;
    fake.members(vec![me("W1AW", "Hiram")]);
    let joining = Joining { caller: id("W1AW"), attributes: hiram(), greeting: String::new() };
    let mut mode = ChatMode::join(conferences, joining).await.unwrap();
    asked(&mut fake).await;
    let mut io = MockIo::new();
    let feed = io.feed();
    let written = io.output_handle();
    let mut tty = io.take_tty();
    let running = tokio::spawn(async move {
        let mut state = State::new(
            id("W1AW"),
            Proven::Nothing,
            id("N7LEM"),
            userd::test_util::sessions(),
            FIVE_MINUTES,
        );
        let left = mode.run(&mut tty, &mut state).await;
        (left, mode, state)
    });
    shown(&written, "  W1AW\n").await;
    feed.send(Bytes::from_static(b"/B\r")).await.unwrap();
    let (left, mut mode, mut state) = running.await.unwrap();
    assert_eq!(left, Some(Leave::Back));
    assert_eq!(asked(&mut fake).await, Asked::Leave { topic: general() });

    let mut io = MockIo::new();
    let feed = io.feed();
    let written = io.output_handle();
    let mut tty = io.take_tty();
    let running = tokio::spawn(async move {
        let left = mode.run(&mut tty, &mut state).await;
        (left, mode)
    });
    assert_eq!(asked(&mut fake).await, Asked::Join { topic: general(), attributes: hiram() });
    let all = shown(&written, "  W1AW\n").await;
    feed.send(Bytes::from_static(b"/B\r")).await.unwrap();
    assert_eq!(running.await.unwrap().0, Some(Leave::Back));
    assert_eq!(all, "Users in topic General:\n  W1AW\n");
}

#[tokio::test]
async fn a_caller_in_chat_when_chatd_goes_is_told_so_and_is_joined_again_when_they_come_back() {
    let (conferences, mut fake) = chatd_client::test_util::fake_conferences().await;
    fake.members(vec![me("W1AW", "Hiram")]);
    let joining = Joining { caller: id("W1AW"), attributes: hiram(), greeting: String::new() };
    let mut mode = ChatMode::join(conferences, joining).await.unwrap();
    assert_eq!(asked(&mut fake).await, Asked::Join { topic: general(), attributes: hiram() });
    let mut io = MockIo::new();
    let _feed = io.feed();
    let mut state = State::new(
        id("W1AW"),
        Proven::Nothing,
        id("N7LEM"),
        userd::test_util::sessions(),
        FIVE_MINUTES,
    );
    fake.close();
    assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
    assert_eq!(
        io.take_output().await,
        ["Users:\n  W1AW\n", "*** Chat has closed, so you have left it.\n"]
    );

    let mut io = MockIo::new();
    let feed = io.feed();
    let written = io.output_handle();
    let mut tty = io.take_tty();
    let running = tokio::spawn(async move { mode.run(&mut tty, &mut state).await });
    assert_eq!(asked(&mut fake).await, Asked::Join { topic: general(), attributes: hiram() });
    let all = shown(&written, "  W1AW\n").await;
    feed.send(Bytes::from_static(b"/B\r")).await.unwrap();
    assert_eq!(running.await.unwrap(), Some(Leave::Back));
    assert_eq!(all, "Users in topic General:\n  W1AW\n");
}

#[tokio::test]
async fn slash_t_alone_lists_the_active_topics_and_who_is_in_each() {
    let (conferences, mut fake) = chatd_client::test_util::fake_conferences().await;
    fake.members(vec![me("W1AW", "Hiram")]);
    fake.topics(vec![
        (general(), vec![me("W1AW", "Hiram"), here("KZ2X", "Dan")]),
        (Topic::Chat(chatd_client::chat::Topic::new("Empty")), vec![]),
    ]);
    let joining = Joining { caller: id("W1AW"), attributes: hiram(), greeting: String::new() };
    let mut mode = ChatMode::join(conferences, joining).await.unwrap();
    asked(&mut fake).await;
    let mut io = MockIo::new();
    let feed = io.feed();
    let written = io.output_handle();
    let mut tty = io.take_tty();
    let running = tokio::spawn(async move {
        let mut state = State::new(
            id("W1AW"),
            Proven::Nothing,
            id("N7LEM"),
            userd::test_util::sessions(),
            FIVE_MINUTES,
        );
        let left = mode.run(&mut tty, &mut state).await;
        (left, mode)
    });
    shown(&written, "  W1AW\n").await;

    feed.send(Bytes::from_static(b"/T\r")).await.unwrap();
    assert_eq!(asked(&mut fake).await, Asked::Topics { conference: Conference::Chat });
    let all = shown(&written, "Empty\n").await;
    assert_eq!(all, "Users:\n  W1AW\nActive Topics are:\nGeneral\n   W1AW KZ2X\nEmpty\n");
    feed.send(Bytes::from_static(b"/B\r")).await.unwrap();
    assert_eq!(running.await.unwrap().0, Some(Leave::Back));
}

#[tokio::test]
async fn slash_h_replays_the_lines_said_within_the_minutes_asked() {
    let (conferences, mut fake) = chatd_client::test_util::fake_conferences().await;
    let now = jiff::Timestamp::now();
    let mut early = down(said(&general(), here("KZ2X", "Dan"), "an hour ago", None));
    early.at = now - jiff::SignedDuration::from_secs(3600);
    let mut late = down(said(&general(), here("KZ2X", "Dan"), "a minute ago", None));
    late.at = now - jiff::SignedDuration::from_secs(60);
    fake.history(vec![early, late]);
    let joining = Joining { caller: id("W1AW"), attributes: hiram(), greeting: String::new() };
    let mut mode = ChatMode::join(conferences, joining).await.unwrap();
    asked(&mut fake).await;
    let mut io = MockIo::new();
    let feed = io.feed();
    let written = io.output_handle();
    let mut tty = io.take_tty();
    let running = tokio::spawn(async move {
        let mut state = State::new(
            id("W1AW"),
            Proven::Nothing,
            id("N7LEM"),
            userd::test_util::sessions(),
            FIVE_MINUTES,
        );
        let left = mode.run(&mut tty, &mut state).await;
        (left, mode)
    });

    feed.send(Bytes::from_static(b"/HI 10\r")).await.unwrap();
    assert_eq!(asked(&mut fake).await, Asked::History { topic: general() });
    let all = shown(&written, "a minute ago\n").await;
    assert_eq!(all, "Users:\nHistory (last 10 min):\nKZ2X: a minute ago\n");
    feed.send(Bytes::from_static(b"/B\r")).await.unwrap();
    assert_eq!(running.await.unwrap().0, Some(Leave::Back));
}

#[tokio::test]
async fn slash_k_p_and_f_show_the_known_nodes_the_links_and_force_them_up() {
    use chatd_client::conference::{ChatLink, KnownNode};
    use urf::netrom::Alias;
    let (conferences, mut fake) = chatd_client::test_util::fake_conferences().await;
    fake.nodes(vec![
        KnownNode {
            id: id("N7LEM"),
            alias: Some(Alias::parse("LEM").unwrap()),
            version: Some("unode-0.1.0".into()),
            local: true,
        },
        KnownNode { id: id("VK2DOT"), alias: None, version: None, local: false },
    ]);
    fake.links(vec![ChatLink {
        id: id("VK2DOT"),
        alias: Some(Alias::parse("RAZOR").unwrap()),
        life: chatd_client::chat::Life::Linked,
    }]);
    let joining = Joining { caller: id("W1AW"), attributes: hiram(), greeting: String::new() };
    let mut mode = ChatMode::join(conferences, joining).await.unwrap();
    asked(&mut fake).await;
    let mut io = MockIo::new();
    let feed = io.feed();
    let written = io.output_handle();
    let mut tty = io.take_tty();
    let running = tokio::spawn(async move {
        let mut state = State::new(
            id("W1AW"),
            Proven::Nothing,
            id("N7LEM"),
            userd::test_util::sessions(),
            FIVE_MINUTES,
        );
        let left = mode.run(&mut tty, &mut state).await;
        (left, mode)
    });

    feed.send(Bytes::from_static(b"/K\r")).await.unwrap();
    assert_eq!(asked(&mut fake).await, Asked::Nodes);
    shown(&written, "v?\n").await;
    feed.send(Bytes::from_static(b"/P\r")).await.unwrap();
    assert_eq!(asked(&mut fake).await, Asked::Links);
    shown(&written, "Linked\n").await;
    feed.send(Bytes::from_static(b"/F\r")).await.unwrap();
    assert_eq!(asked(&mut fake).await, Asked::Relink);
    let all = shown(&written, "forced\n").await;
    assert_eq!(
        all,
        "Users:\nKnown nodes:\n  N7LEM (LEM) *local*\n  VK2DOT v?\n\
         Chat links:\n  VK2DOT (RAZOR) — Linked\nLink reconnect forced\n"
    );
    feed.send(Bytes::from_static(b"/B\r")).await.unwrap();
    assert_eq!(running.await.unwrap().0, Some(Leave::Back));
}

async fn shows(mode: &mut ChatMode, line: &str) -> BString {
    match relay::FarEnd::typed(mode, Typed::Line(line.to_owned().into())).await {
        Then::Show(Some(shown)) => shown,
        _ => panic!("{line:?} shows something"),
    }
}

#[tokio::test]
async fn a_caller_is_told_of_what_chatd_did_not_answer_and_it_changes_nothing() {
    let (conferences, fake) = chatd_client::test_util::fake_conferences().await;
    let joining = Joining { caller: id("W1AW"), attributes: hiram(), greeting: String::new() };
    let mut mode = ChatMode::join(conferences, joining).await.unwrap();
    fake.goes_away();
    for line in [
        "hello",
        "/s KZ2X hello",
        "/users",
        "/topic",
        "/topic WX",
        "/name Percy",
        "/qth Newington",
        "/known",
        "/ports",
        "/history",
        "/force",
    ] {
        assert_eq!(shows(&mut mode, line).await, "Chat is not available.\n", "{line}");
    }
    assert_eq!(shows(&mut mode, "/name").await, "Name: Hiram\n");
    assert_eq!(shows(&mut mode, "/qth").await, "QTH: Hartford\n");
    assert_eq!(shows(&mut mode, "/topic General").await, "Topic changed to: General\n");
}
