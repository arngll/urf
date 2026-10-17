// SPDX-License-Identifier: ISC

use bytes::Bytes;
use urf::station::bus::{Attributes, Conference, Event, Kind, Topic, Up};
use urf::types::station;

use super::{BEHIND, ChatMode, Joining};
use crate::session::Proven;
use crate::session::State;
use crate::session::mock_io::MockIo;
use crate::session::mode::Leave;
use crate::session::mode::Mode;
use crate::session::mode::bus_tests::{down, heard, here, said, shown};

fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap()
}

fn general() -> Topic {
    Topic::Chat(urf::chat::message::Topic::default())
}

fn hiram() -> Attributes {
    Attributes { name: "Hiram".into(), qth: "Hartford".into(), personal: String::new() }
}

#[tokio::test]
async fn a_caller_joins_hears_and_says_in_bpq_form() {
    let (bus, mut fake) = urf::test_util::fake_bus().await;
    let joining = Joining {
        caller: id("W1AW"),
        attributes: hiram(),
        greeting: "Hello W1AW, welcome to N7LEM chat\nType /H for help\n".into(),
    };
    let mut mode = ChatMode::join(bus, joining).await.unwrap();
    assert_eq!(heard(&mut fake).await, Up::Join { topic: general(), attributes: hiram() });

    let mut io = MockIo::new();
    let feed = io.feed();
    let written = io.output_handle();
    let mut tty = io.take_tty();
    let running = tokio::spawn(async move {
        let mut state = State::new(id("W1AW"), Proven::Nothing, id("N7LEM"));
        let left = mode.run(&mut tty, &mut state).await;
        (left, mode)
    });

    let members = vec![here("W1AW", "Hiram"), here("KZ2X", "Dan")];
    fake.tell.send(Ok(down(Event::Joined { topic: general(), members }))).unwrap();
    shown(&written, "  KZ2X\n").await;
    feed.send(Bytes::from_static(b"hello all\r")).await.unwrap();
    assert_eq!(
        heard(&mut fake).await,
        Up::Say { topic: general(), kind: Kind::Line, text: "hello all".into(), to: None }
    );
    fake.tell.send(Ok(down(said(&general(), here("W1AW", "Hiram"), "hello all", None)))).unwrap();
    fake.tell.send(Ok(down(said(&general(), here("KZ2X", "Dan"), "hi Hiram", None)))).unwrap();
    shown(&written, "KZ2X: hi Hiram\n").await;
    feed.send(Bytes::from_static(b"/S KZ2X see you\r")).await.unwrap();
    assert_eq!(
        heard(&mut fake).await,
        Up::Say {
            topic: general(),
            kind: Kind::Line,
            text: "see you".into(),
            to: Some("KZ2X".into())
        }
    );
    fake.tell
        .send(Ok(down(said(&general(), here("KZ2X", "Dan"), "bye now", Some("W1AW")))))
        .unwrap();
    let all = shown(&written, "*** Private from KZ2X: bye now\n").await;
    feed.send(Bytes::from_static(b"/B\r")).await.unwrap();
    let (left, _mode) = running.await.unwrap();
    assert_eq!(left, Some(Leave::Back));
    assert_eq!(heard(&mut fake).await, Up::Leave { topic: general() });
    assert_eq!(
        all,
        "Hello W1AW, welcome to N7LEM chat\nType /H for help\nUsers:\n  W1AW\n  KZ2X\n\
         KZ2X: hi Hiram\nPrivate to KZ2X: see you\n*** Private from KZ2X: bye now\n"
    );
}

#[tokio::test]
async fn a_caller_the_bus_cut_off_for_falling_behind_is_told_why() {
    let (bus, mut fake) = urf::test_util::fake_bus().await;
    let joining = Joining { caller: id("W1AW"), attributes: hiram(), greeting: String::new() };
    let mut mode = ChatMode::join(bus, joining).await.unwrap();
    heard(&mut fake).await;
    fake.tell.send(Err(tonic_status())).unwrap();

    let mut io = MockIo::new();
    let _feed = io.feed();
    let mut state = State::new(id("W1AW"), Proven::Nothing, id("N7LEM"));
    assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
    assert_eq!(io.take_output().await, [BEHIND]);
}

#[tokio::test]
async fn a_caller_the_bus_cut_off_is_joined_anew_when_they_come_back() {
    let (bus, mut fake) = urf::test_util::fake_bus().await;
    let joining = Joining { caller: id("W1AW"), attributes: hiram(), greeting: String::new() };
    let mut mode = ChatMode::join(bus, joining).await.unwrap();
    heard(&mut fake).await;
    fake.tell.send(Err(tonic_status())).unwrap();
    let mut io = MockIo::new();
    let _feed = io.feed();
    let mut state = State::new(id("W1AW"), Proven::Nothing, id("N7LEM"));
    assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));

    let mut io = MockIo::new();
    let feed = io.feed();
    let written = io.output_handle();
    let mut tty = io.take_tty();
    let running = tokio::spawn(async move { mode.run(&mut tty, &mut state).await });
    fake.attached_again().await;
    assert_eq!(heard(&mut fake).await, Up::Join { topic: general(), attributes: hiram() });
    let members = vec![here("W1AW", "Hiram"), here("KZ2X", "Dan")];
    fake.tell.send(Ok(down(Event::Joined { topic: general(), members }))).unwrap();
    let all = shown(&written, "  KZ2X\n").await;
    feed.send(Bytes::from_static(b"/B\r")).await.unwrap();
    assert_eq!(running.await.unwrap(), Some(Leave::Back));
    assert_eq!(all, "Users in topic General:\n  W1AW\n  KZ2X\n");
}

#[tokio::test]
async fn a_caller_who_said_bye_is_joined_again_when_they_come_back() {
    let (bus, mut fake) = urf::test_util::fake_bus().await;
    let joining = Joining { caller: id("W1AW"), attributes: hiram(), greeting: String::new() };
    let mut mode = ChatMode::join(bus, joining).await.unwrap();
    heard(&mut fake).await;
    let mut io = MockIo::new();
    let feed = io.feed();
    let written = io.output_handle();
    let mut tty = io.take_tty();
    let running = tokio::spawn(async move {
        let mut state = State::new(id("W1AW"), Proven::Nothing, id("N7LEM"));
        let left = mode.run(&mut tty, &mut state).await;
        (left, mode, state)
    });
    let members = vec![here("W1AW", "Hiram")];
    fake.tell.send(Ok(down(Event::Joined { topic: general(), members }))).unwrap();
    shown(&written, "  W1AW\n").await;
    feed.send(Bytes::from_static(b"/B\r")).await.unwrap();
    let (left, mut mode, mut state) = running.await.unwrap();
    assert_eq!(left, Some(Leave::Back));
    assert_eq!(heard(&mut fake).await, Up::Leave { topic: general() });

    let mut io = MockIo::new();
    let feed = io.feed();
    let written = io.output_handle();
    let mut tty = io.take_tty();
    let running = tokio::spawn(async move {
        let left = mode.run(&mut tty, &mut state).await;
        (left, mode)
    });
    assert_eq!(heard(&mut fake).await, Up::Join { topic: general(), attributes: hiram() });
    let members = vec![here("W1AW", "Hiram")];
    fake.tell.send(Ok(down(Event::Joined { topic: general(), members }))).unwrap();
    shown(&written, "  W1AW\n").await;
    feed.send(Bytes::from_static(b"/B\r")).await.unwrap();
    assert_eq!(running.await.unwrap().0, Some(Leave::Back));
}

#[tokio::test]
async fn slash_t_alone_lists_the_active_topics_and_who_is_in_each() {
    let (bus, mut fake) = urf::test_util::fake_bus().await;
    let joining = Joining { caller: id("W1AW"), attributes: hiram(), greeting: String::new() };
    let mut mode = ChatMode::join(bus, joining).await.unwrap();
    heard(&mut fake).await;
    let mut io = MockIo::new();
    let feed = io.feed();
    let written = io.output_handle();
    let mut tty = io.take_tty();
    let running = tokio::spawn(async move {
        let mut state = State::new(id("W1AW"), Proven::Nothing, id("N7LEM"));
        let left = mode.run(&mut tty, &mut state).await;
        (left, mode)
    });
    let members = vec![here("W1AW", "Hiram")];
    fake.tell.send(Ok(down(Event::Joined { topic: general(), members }))).unwrap();
    shown(&written, "  W1AW\n").await;

    feed.send(Bytes::from_static(b"/T\r")).await.unwrap();
    assert_eq!(heard(&mut fake).await, Up::Topics { conference: Conference::Chat });
    let topics = vec![
        (general(), vec![here("W1AW", "Hiram"), here("KZ2X", "Dan")]),
        (Topic::Chat(urf::chat::message::Topic::new("Empty")), vec![]),
    ];
    fake.tell.send(Ok(down(Event::Topics { conference: Conference::Chat, topics }))).unwrap();
    let all = shown(&written, "Empty\n").await;
    assert_eq!(all, "Users:\n  W1AW\nActive Topics are:\nGeneral\n   W1AW KZ2X\nEmpty\n");
    feed.send(Bytes::from_static(b"/B\r")).await.unwrap();
    assert_eq!(running.await.unwrap().0, Some(Leave::Back));
}

fn tonic_status() -> urf::test_util::Status {
    urf::test_util::Status::resource_exhausted("the reader fell behind")
}
