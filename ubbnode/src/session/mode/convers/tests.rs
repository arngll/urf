// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use bytes::Bytes;
use urf::convers::protocol::Channel;
use urf::station::bus::{Attributes, Event, Kind, Topic, Up};
use urf::types::station;

use super::{BEHIND, Conference, ConversCommands, ConversMode, Entry, command};
use crate::definitions::bind::Bound;
use crate::session::Proven;
use crate::session::State;
use crate::session::mock_io::MockIo;
use crate::session::mode::Leave;
use crate::session::mode::Mode;
use crate::session::mode::bus_tests::{down, heard, here, said, shown};

fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap()
}

fn conference() -> Conference {
    Conference { host: "n7lem".into(), names: BTreeMap::from([("wx".to_owned(), Channel(5))]) }
}

fn channel(n: u32) -> Topic {
    Topic::Convers(Channel(n))
}

fn named(name: &str) -> Attributes {
    Attributes { name: name.into(), ..Attributes::default() }
}

#[tokio::test]
async fn a_caller_names_themselves_moves_and_speaks_as_convers_shows_it() {
    let (bus, mut fake) = urf::test_util::fake_bus().await;
    let mut mode = ConversMode::join(bus, id("W1AW"), conference(), Entry::Address).await.unwrap();
    assert_eq!(heard(&mut fake).await, Up::Join { topic: channel(0), attributes: named("") });

    let mut io = MockIo::new();
    let feed = io.feed();
    let written = io.output_handle();
    let mut tty = io.take_tty();
    let running = tokio::spawn(async move {
        let mut state = State::new(id("W1AW"), Proven::Nothing, id("N7LEM"));
        let left = mode.run(&mut tty, &mut state).await;
        (left, mode)
    });

    feed.send(Bytes::from_static(b"hello\r")).await.unwrap();
    shown(&written, "first").await;
    feed.send(Bytes::from_static(b"/name hiram\r")).await.unwrap();
    assert_eq!(heard(&mut fake).await, Up::Rename { name: "hiram".into() });
    feed.send(Bytes::from_static(b"/channel wx\r")).await.unwrap();
    assert_eq!(heard(&mut fake).await, Up::Leave { topic: channel(0) });
    assert_eq!(heard(&mut fake).await, Up::Join { topic: channel(5), attributes: named("hiram") });
    feed.send(Bytes::from_static(b"rain here\r")).await.unwrap();
    assert_eq!(
        heard(&mut fake).await,
        Up::Say { topic: channel(5), kind: Kind::Line, text: "rain here".into(), to: None }
    );
    fake.tell.send(Ok(down(said(&channel(5), here("KZ2X", "dan"), "sun here", None)))).unwrap();
    fake.tell
        .send(Ok(down(Event::Arrived { topic: channel(5), member: here("VK2DOT", "") })))
        .unwrap();
    let all = shown(&written, "*** vk2dot has joined channel 5.\n").await;
    feed.send(Bytes::from_static(b"/bye\r")).await.unwrap();
    let (left, _mode) = running.await.unwrap();
    assert_eq!(left, Some(Leave::Back));
    assert_eq!(heard(&mut fake).await, Up::Leave { topic: channel(5) });
    assert_eq!(
        all,
        "CONVERS.  Type /name <yours> before you speak, /? for help.\n\
         *** Tell me who you are first: /name <yours>.\n\
         *** You are hiram on channel 0.\n*** Now on channel 5.\n\
         <dan> sun here\n*** vk2dot has joined channel 5.\n"
    );
}

#[tokio::test]
async fn a_caller_the_bus_cut_off_for_falling_behind_is_told_why() {
    let (bus, mut fake) = urf::test_util::fake_bus().await;
    let mut mode = ConversMode::join(bus, id("W1AW"), conference(), Entry::Node).await.unwrap();
    heard(&mut fake).await;
    fake.tell
        .send(Err(urf::test_util::Status::resource_exhausted("the reader fell behind")))
        .unwrap();
    let mut io = MockIo::new();
    let _feed = io.feed();
    let mut state = State::new(id("W1AW"), Proven::Nothing, id("N7LEM"));
    assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
    assert_eq!(
        io.take_output().await,
        ["CONVERS.  /? for help.\n*** You are W1AW on channel 0.\n", BEHIND]
    );
}

#[tokio::test]
async fn a_caller_the_bus_cut_off_is_joined_anew_when_they_come_back() {
    let (bus, mut fake) = urf::test_util::fake_bus().await;
    let mut mode = ConversMode::join(bus, id("W1AW"), conference(), Entry::Node).await.unwrap();
    heard(&mut fake).await;
    fake.tell
        .send(Err(urf::test_util::Status::resource_exhausted("the reader fell behind")))
        .unwrap();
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
    assert_eq!(heard(&mut fake).await, Up::Join { topic: channel(0), attributes: named("W1AW") });
    let members = vec![here("W1AW", "W1AW"), here("KZ2X", "dan")];
    fake.tell.send(Ok(down(Event::Joined { topic: channel(0), members }))).unwrap();
    let all = shown(&written, "dan").await;
    feed.send(Bytes::from_static(b"/bye\r")).await.unwrap();
    assert_eq!(running.await.unwrap(), Some(Leave::Back));
    assert_eq!(
        all,
        "Channel  Name        Host        \n\
         0        W1AW        n7lem       \n\
         0        dan         n7lem       \n"
    );
}

#[test]
fn a_command_answers_to_any_prefix_of_its_name() {
    assert_eq!(command("who"), Ok(ConversCommands::Who));
    assert_eq!(command("wh"), Ok(ConversCommands::Who));
    assert_eq!(command("WHO"), Ok(ConversCommands::Who));
    assert_eq!(command("vers"), Ok(ConversCommands::Version));
    assert_eq!(command("?"), Ok(ConversCommands::Help));
    assert_eq!(command("help"), Ok(ConversCommands::Help));
    assert_eq!(command("p away"), Ok(ConversCommands::Personal("away".into())));
}

#[test]
fn a_prefix_two_commands_share_is_the_first_in_jnos_order() {
    assert_eq!(command("w"), Ok(ConversCommands::Who), "who is before write");
    assert_eq!(
        command("wr N7LEM hi"),
        Ok(ConversCommands::Message { who: "N7LEM".into(), text: "hi".into() })
    );
    assert_eq!(command(""), Ok(ConversCommands::Help), "the empty prefix is the first, ?");
}

#[test]
fn exit_and_quit_are_bye() {
    assert_eq!(command("e"), Ok(ConversCommands::Bye));
    assert_eq!(command("quit"), Ok(ConversCommands::Bye));
    assert_eq!(command("bye"), Ok(ConversCommands::Bye));
}

#[test]
fn channel_with_nothing_asks_and_with_a_word_moves() {
    assert_eq!(command("channel"), Ok(ConversCommands::Channel(None)));
    assert_eq!(command("channel 3"), Ok(ConversCommands::Channel(Some("3".into()))));
    assert_eq!(
        command("chan wx"),
        Ok(ConversCommands::Channel(Some("wx".into()))),
        "a channel may be named as well as numbered"
    );
}

#[test]
fn a_message_is_a_name_and_the_rest_of_the_line() {
    let copy = ConversCommands::Message { who: "N7LEM".into(), text: "how copy? [over] /k".into() };
    assert_eq!(command("msg N7LEM how copy? [over] /k"), Ok(copy.clone()));
    assert_eq!(command("write N7LEM how copy? [over] /k"), Ok(copy), "write is msg");
}

#[test]
fn an_invitation_names_who_and_may_name_the_channel() {
    assert_eq!(
        command("invite n7lem"),
        Ok(ConversCommands::Invite { who: "n7lem".into(), channel: None })
    );
    assert_eq!(
        command("i n7lem 3"),
        Ok(ConversCommands::Invite { who: "n7lem".into(), channel: Some(Channel(3)) })
    );
}

#[test]
fn a_name_is_the_rest_of_the_line_or_nothing() {
    assert_eq!(command("name"), Ok(ConversCommands::Name(String::new())));
    assert_eq!(command("n Hiram Percy"), Ok(ConversCommands::Name("Hiram Percy".into())));
}

#[test]
fn a_word_that_is_no_command_is_refused() {
    assert_eq!(
        command("xyzzy").map_err(|shown| shown.to_string()),
        Err("*** Unknown command: xyzzy".to_owned())
    );
}

mod properties {
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn any_line_is_a_command_or_is_refused(line in any::<String>()) {
            let _ = super::command(&line);
        }
    }
}

#[test]
fn the_definitions_are_held_to_the_command_set() {
    let defs = crate::definitions::Definitions::parse(super::CONVERS).unwrap();
    assert_eq!(defs.binds(), Some("ConversCommands"));
    assert_eq!(defs.aligned_with(ConversCommands::signatures()), Ok(()));
}
