// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use bytes::Bytes;
use chatd_client::conference::{Attributes, Conference as Which, Event, Kind, Member, Node, Topic};
use chatd_client::convers::Channel;
use chatd_client::test_util::Asked;
use urf::types::convers::Name;
use urf::types::station;

use super::{Conference, ConversCommands, ConversMode, Entry, command};
use crate::definitions::bind::Bound;
use crate::session::Proven;
use crate::session::State;
use crate::session::mock_io::MockIo;
use crate::session::mode::Leave;
use crate::session::mode::Mode;
use crate::session::mode::conference_tests::{asked, down, here, me, said, shown};
use crate::session::mode::relay::{Relay, Then};

fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap()
}

fn called(name: &str) -> Name {
    Name::parse(name).unwrap()
}

fn conference() -> Conference {
    Conference { host: called("n7lem"), names: BTreeMap::from([("wx".to_owned(), Channel(5))]) }
}

fn channel(n: u32) -> Topic {
    Topic::Convers(Channel(n))
}

fn named(name: &str) -> Attributes {
    Attributes { name: name.into(), ..Attributes::default() }
}

#[tokio::test]
async fn a_caller_names_themselves_moves_and_speaks_as_convers_shows_it() {
    let (conferences, mut fake) = chatd_client::test_util::fake_conferences().await;
    let mut mode =
        ConversMode::join(conferences, id("W1AW"), conference(), Entry::Address).await.unwrap();
    assert_eq!(asked(&mut fake).await, Asked::Join { topic: channel(0), attributes: named("") });

    let mut io = MockIo::new();
    let feed = io.feed();
    let written = io.output_handle();
    let mut tty = io.take_tty();
    let running = tokio::spawn(async move {
        let mut state =
            State::new(id("W1AW"), Proven::Nothing, id("N7LEM"), userd::test_util::sessions());
        let left = mode.run(&mut tty, &mut state).await;
        (left, mode)
    });

    feed.send(Bytes::from_static(b"hello\r")).await.unwrap();
    shown(&written, "first").await;
    feed.send(Bytes::from_static(b"/name hiram\r")).await.unwrap();
    assert_eq!(asked(&mut fake).await, Asked::Topics { conference: Which::Convers });
    assert_eq!(asked(&mut fake).await, Asked::Rename { name: "hiram".into() });
    feed.send(Bytes::from_static(b"/channel wx\r")).await.unwrap();
    assert_eq!(
        asked(&mut fake).await,
        Asked::Join { topic: channel(5), attributes: named("hiram") }
    );
    feed.send(Bytes::from_static(b"rain here\r")).await.unwrap();
    assert_eq!(
        asked(&mut fake).await,
        Asked::Say { topic: channel(5), kind: Kind::Line, text: "rain here".into(), to: None }
    );
    fake.publish(&down(said(&channel(5), here("KZ2X", "dan"), "sun here", None)));
    fake.publish(&down(Event::Arrived { topic: channel(5), member: here("VK2DOT", "") }));
    let all = shown(&written, "*** vk2dot has joined channel 5.\n").await;
    feed.send(Bytes::from_static(b"/bye\r")).await.unwrap();
    let (left, _mode) = running.await.unwrap();
    assert_eq!(left, Some(Leave::Back));
    assert_eq!(asked(&mut fake).await, Asked::Leave { topic: channel(5) });
    assert_eq!(
        all,
        "CONVERS.  Type /name <yours> before you speak, /? for help.\n\
         *** Tell me who you are first: /name <yours>.\n\
         *** You are hiram on channel 0.\n*** Now on channel 5.\n\
         <dan> sun here\n*** vk2dot has joined channel 5.\n"
    );
}

#[tokio::test]
async fn slash_who_lists_the_members_of_the_channel() {
    let (conferences, mut fake) = chatd_client::test_util::fake_conferences().await;
    fake.members(vec![me("W1AW", "W1AW"), here("KZ2X", "dan")]);
    let mut mode =
        ConversMode::join(conferences, id("W1AW"), conference(), Entry::Node).await.unwrap();
    assert_eq!(asked(&mut fake).await, Asked::Topics { conference: Which::Convers });
    assert_eq!(
        asked(&mut fake).await,
        Asked::Join { topic: channel(0), attributes: named("W1AW") }
    );
    let mut io = MockIo::new();
    let feed = io.feed();
    let written = io.output_handle();
    let mut tty = io.take_tty();
    let running = tokio::spawn(async move {
        let mut state =
            State::new(id("W1AW"), Proven::Nothing, id("N7LEM"), userd::test_util::sessions());
        mode.run(&mut tty, &mut state).await
    });
    feed.send(Bytes::from_static(b"/who\r")).await.unwrap();
    assert_eq!(asked(&mut fake).await, Asked::Members { topic: channel(0) });
    let all = shown(&written, "dan").await;
    feed.send(Bytes::from_static(b"/bye\r")).await.unwrap();
    assert_eq!(running.await.unwrap(), Some(Leave::Back));
    assert_eq!(
        all,
        "CONVERS.  /? for help.\n*** You are W1AW on channel 0.\n\
         Channel  Name        Host        \n\
         0        W1AW        n7lem       \n\
         0        dan         n7lem       \n"
    );
}

#[tokio::test]
async fn a_caller_whose_callsign_someone_here_goes_by_must_choose_another_name() {
    let (conferences, mut fake) = chatd_client::test_util::fake_conferences().await;
    let kz2x = (channel(3), vec![here("KZ2X", "w1aw")]);
    fake.topics(vec![kz2x.clone()]);
    let mut mode =
        ConversMode::join(conferences, id("W1AW"), conference(), Entry::Node).await.unwrap();
    assert_eq!(asked(&mut fake).await, Asked::Topics { conference: Which::Convers });
    assert_eq!(asked(&mut fake).await, Asked::Join { topic: channel(0), attributes: named("") });
    fake.topics(vec![(channel(0), vec![me("W1AW", "")]), kz2x]);

    let mut io = MockIo::new();
    let feed = io.feed();
    let written = io.output_handle();
    let mut tty = io.take_tty();
    let running = tokio::spawn(async move {
        let mut state =
            State::new(id("W1AW"), Proven::Nothing, id("N7LEM"), userd::test_util::sessions());
        mode.run(&mut tty, &mut state).await
    });
    feed.send(Bytes::from_static(b"hello\r")).await.unwrap();
    feed.send(Bytes::from_static(b"/name w1aw\r")).await.unwrap();
    assert_eq!(asked(&mut fake).await, Asked::Topics { conference: Which::Convers });
    feed.send(Bytes::from_static(b"/name hiram\r")).await.unwrap();
    assert_eq!(asked(&mut fake).await, Asked::Topics { conference: Which::Convers });
    assert_eq!(asked(&mut fake).await, Asked::Rename { name: "hiram".into() });
    let all = shown(&written, "hiram").await;
    feed.send(Bytes::from_static(b"/bye\r")).await.unwrap();
    assert_eq!(running.await.unwrap(), Some(Leave::Back));
    assert_eq!(
        all,
        "CONVERS.  /? for help.\n*** W1AW is taken here.  Choose another.\n\
         *** Tell me who you are first: /name <yours>.\n\
         *** w1aw is taken here.  Choose another.\n\
         *** You are hiram on channel 0.\n"
    );
}

async fn answered(mode: &mut ConversMode, line: &str) -> String {
    match mode.typed(line).await {
        Then::Show(Some(shown)) => shown,
        _ => panic!("{line} shows something"),
    }
}

#[tokio::test]
async fn a_name_of_two_words_or_of_more_than_ten_characters_is_cut_to_what_the_hosts_can_carry() {
    let (conferences, mut fake) = chatd_client::test_util::fake_conferences().await;
    let mut mode =
        ConversMode::join(conferences, id("W1AW"), conference(), Entry::Address).await.unwrap();
    assert_eq!(answered(&mut mode, "/name Hiram Percy").await, "*** You are Hiram on channel 0.\n");
    assert_eq!(
        answered(&mut mode, "/name HiramPercyMaxim").await,
        "*** You are HiramPercy on channel 0.\n"
    );

    assert_eq!(asked(&mut fake).await, Asked::Join { topic: channel(0), attributes: named("") });
    assert_eq!(asked(&mut fake).await, Asked::Topics { conference: Which::Convers });
    assert_eq!(asked(&mut fake).await, Asked::Rename { name: "Hiram".into() });
    assert_eq!(asked(&mut fake).await, Asked::Topics { conference: Which::Convers });
    assert_eq!(asked(&mut fake).await, Asked::Rename { name: "HiramPercy".into() });
}

#[tokio::test]
async fn a_private_line_reaches_a_caller_from_any_channel_and_a_public_one_only_from_theirs() {
    let (conferences, _fake) = chatd_client::test_util::fake_conferences().await;
    let mut mode =
        ConversMode::join(conferences, id("W1AW"), conference(), Entry::Address).await.unwrap();
    let mut heard = |to| mode.heard(&down(said(&channel(3), here("KZ2X", "dan"), "psst", to)));
    assert_eq!(heard(Some("w1aw")), Some("*dan* psst\n".to_owned()));
    assert_eq!(heard(None), None);
}

#[tokio::test]
async fn another_session_of_the_callers_address_is_shown_as_anyone_else_is() {
    let (conferences, _fake) = chatd_client::test_util::fake_conferences().await;
    let mut mode =
        ConversMode::join(conferences, id("W1AW"), conference(), Entry::Address).await.unwrap();
    mode.typed("/name hiram").await;
    let mut heard = |event: Event| mode.heard(&down(event));
    let line = |from, to| said(&channel(0), from, "hello", to);

    let arrived = |member| Event::Arrived { topic: channel(0), member };
    assert_eq!(heard(arrived(me("W1AW", "hiram"))), None);
    assert_eq!(
        heard(arrived(here("W1AW", "percy"))),
        Some("*** percy has joined channel 0.\n".to_owned())
    );
    assert_eq!(heard(line(me("W1AW", "hiram"), Some("percy"))), None);
    assert_eq!(
        heard(line(here("W1AW", "percy"), Some("hiram"))),
        Some("*percy* hello\n".to_owned())
    );
    assert_eq!(
        heard(line(here("W1AW", "percy"), Some("dan"))),
        None,
        "what the other session says to somebody else"
    );
    assert_eq!(heard(line(here("KZ2X", "dan"), Some("percy"))), None);
    let departed = |member| Event::Departed { topic: channel(0), member };
    assert_eq!(
        heard(departed(here("W1AW", "percy"))),
        Some("*** percy has left channel 0.\n".to_owned())
    );
}

#[tokio::test]
async fn a_member_who_changes_only_their_personal_data_is_not_said_to_have_a_new_name() {
    let (conferences, fake) = chatd_client::test_util::fake_conferences().await;
    fake.members(vec![here("KZ2X", "dan")]);
    let mut mode =
        ConversMode::join(conferences, id("W1AW"), conference(), Entry::Address).await.unwrap();
    let mut heard = |event: Event| mode.heard(&down(event));
    let changed = |member| Event::Changed { topic: channel(0), member };
    let with_data = |mut member: Member| {
        member.attributes.personal = "Newington".to_owned();
        member
    };

    assert_eq!(heard(changed(with_data(here("KZ2X", "dan")))), None);
    assert_eq!(
        heard(changed(with_data(here("KZ2X", "bob")))),
        Some("*** KZ2X is now bob.\n".to_owned())
    );
    assert_eq!(heard(changed(here("KZ2X", "bob"))), None);
    assert_eq!(
        heard(changed(here("KZ2X", "dan"))),
        Some("*** KZ2X is now dan.\n".to_owned()),
        "the first name again is a change too"
    );

    heard(Event::Arrived { topic: channel(0), member: here("VK2DOT", "") });
    assert_eq!(heard(changed(with_data(here("VK2DOT", "")))), None);
    assert_eq!(heard(changed(here("VK2DOT", "dot"))), Some("*** VK2DOT is now dot.\n".to_owned()));

    let far = Member { node: Node::Remote("k0far".into()), ..here("N0CALL", "N0CALL") };
    heard(Event::Arrived { topic: channel(0), member: far.clone() });
    assert_eq!(heard(changed(with_data(far))), None);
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
        Ok(ConversCommands::Message { who: called("N7LEM"), text: "hi".into() })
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
    let copy =
        ConversCommands::Message { who: called("N7LEM"), text: "how copy? [over] /k".into() };
    assert_eq!(command("msg N7LEM how copy? [over] /k"), Ok(copy.clone()));
    assert_eq!(command("write N7LEM how copy? [over] /k"), Ok(copy), "write is msg");
}

#[test]
fn an_invitation_names_who_and_may_name_the_channel() {
    assert_eq!(
        command("invite n7lem"),
        Ok(ConversCommands::Invite { who: called("n7lem"), channel: None })
    );
    assert_eq!(
        command("i n7lem 3"),
        Ok(ConversCommands::Invite { who: called("n7lem"), channel: Some(Channel(3)) })
    );
}

#[test]
fn a_name_is_the_first_word_after_the_command_or_nothing() {
    assert_eq!(command("name"), Ok(ConversCommands::Name(None)));
    assert_eq!(command("n Hiram Percy"), Ok(ConversCommands::Name(Some(called("Hiram")))));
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
