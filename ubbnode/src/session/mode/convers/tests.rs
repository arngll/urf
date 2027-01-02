// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use bstr::{BString, ByteSlice};
use bytes::Bytes;
use chatd_client::conference::{Attributes, Conference as Which, Event, Kind, Member, Node, Topic};
use chatd_client::convers::{Channel, Name};
use chatd_client::test_util::Asked;
use urf::station;
use urf_term::Typed;

use super::{Conference, ConversCommands, ConversMode, Entry, command};
use crate::definitions::bind::Bound;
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
    fake.publish(&down(said(&channel(5), here("KZ2X", "dan"), "sun here", None))).await;
    fake.publish(&down(Event::Arrived { topic: channel(5), member: here("VK2DOT", "") })).await;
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
        let mut state = State::new(
            id("W1AW"),
            Proven::Nothing,
            id("N7LEM"),
            userd::test_util::sessions(),
            FIVE_MINUTES,
        );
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
        let mut state = State::new(
            id("W1AW"),
            Proven::Nothing,
            id("N7LEM"),
            userd::test_util::sessions(),
            FIVE_MINUTES,
        );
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

async fn answered(mode: &mut ConversMode, line: impl AsRef<[u8]>) -> BString {
    let line = line.as_ref();
    match relay::FarEnd::typed(mode, Typed::Line(Bytes::copy_from_slice(line))).await {
        Then::Show(Some(shown)) => shown,
        _ => panic!("{:?} shows something", line.as_bstr()),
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
async fn what_is_typed_and_what_is_heard_are_octets() {
    let (conferences, mut fake) = chatd_client::test_util::fake_conferences().await;
    let mut mode =
        ConversMode::join(conferences, id("W1AW"), conference(), Entry::Address).await.unwrap();
    asked(&mut fake).await;
    assert_eq!(
        answered(&mut mode, b"/name Andr\xE9").await,
        b"*** You are Andr\xE9 on channel 0.\n"
    );
    assert_eq!(asked(&mut fake).await, Asked::Topics { conference: Which::Convers });
    assert_eq!(asked(&mut fake).await, Asked::Rename { name: b"Andr\xE9".into() });
    let line = Typed::Line(Bytes::from_static(b"Tr\xE8s bien\r"));
    relay::FarEnd::typed(&mut mode, line).await;
    let text = b"Tr\xE8s bien".into();
    let said_here = Asked::Say { topic: channel(0), kind: Kind::Line, text, to: None };
    assert_eq!(asked(&mut fake).await, said_here);
    assert_eq!(answered(&mut mode, b"/msg Ren\xE9 \xE0 toi").await, b"*** To Ren\xE9: \xE0 toi\n");
    let said_to = Asked::Say {
        topic: channel(0),
        kind: Kind::Line,
        text: b"\xE0 toi".into(),
        to: Some(b"Ren\xE9".into()),
    };
    assert_eq!(asked(&mut fake).await, said_to);

    let rene = Member {
        attributes: Attributes {
            name: b"Ren\xE9".into(),
            personal: b"Li\xE8ge".into(),
            ..Attributes::default()
        },
        ..here("KZ2X", "")
    };
    let to = b"ANDR\xE9".into();
    let private = Event::Said {
        topic: channel(3),
        from: rene.clone(),
        kind: Kind::Line,
        text: b"\xE0 toi".into(),
        to: Some(to),
    };
    assert_eq!(mode.heard(&down(private)).unwrap(), b"*Ren\xE9* \xE0 toi\n");
    let line = said(&channel(0), rene.clone(), b"\xC0 bient\xF4t", None);
    assert_eq!(mode.heard(&down(line)).unwrap(), b"<Ren\xE9> \xC0 bient\xF4t\n");
    fake.members(vec![rene]);
    assert_eq!(
        answered(&mut mode, "/who").await,
        [
            &b"Channel  Name        Host        \n"[..],
            b"0        Ren\xE9        n7lem       Li\xE8ge\n",
        ]
        .concat()
    );
}

#[tokio::test]
async fn a_private_line_reaches_a_caller_from_any_channel_and_a_public_one_only_from_theirs() {
    let (conferences, _fake) = chatd_client::test_util::fake_conferences().await;
    let mut mode =
        ConversMode::join(conferences, id("W1AW"), conference(), Entry::Address).await.unwrap();
    let mut heard = |to| mode.heard(&down(said(&channel(3), here("KZ2X", "dan"), "psst", to)));
    assert_eq!(heard(Some("w1aw")), Some("*dan* psst\n".into()));
    assert_eq!(heard(None), None);
}

#[tokio::test]
async fn another_session_of_the_callers_address_is_shown_as_anyone_else_is() {
    let (conferences, _fake) = chatd_client::test_util::fake_conferences().await;
    let mut mode =
        ConversMode::join(conferences, id("W1AW"), conference(), Entry::Address).await.unwrap();
    relay::FarEnd::typed(&mut mode, Typed::Line("/name hiram".into())).await;
    let mut heard = |event: Event| mode.heard(&down(event));
    let line = |from, to| said(&channel(0), from, "hello", to);

    let arrived = |member| Event::Arrived { topic: channel(0), member };
    assert_eq!(heard(arrived(me("W1AW", "hiram"))), None);
    assert_eq!(
        heard(arrived(here("W1AW", "percy"))),
        Some("*** percy has joined channel 0.\n".into())
    );
    assert_eq!(heard(line(me("W1AW", "hiram"), Some("percy"))), None);
    assert_eq!(heard(line(here("W1AW", "percy"), Some("hiram"))), Some("*percy* hello\n".into()));
    assert_eq!(
        heard(line(here("W1AW", "percy"), Some("dan"))),
        None,
        "what the other session says to somebody else"
    );
    assert_eq!(heard(line(here("KZ2X", "dan"), Some("percy"))), None);
    let departed = |member| Event::Departed { topic: channel(0), member };
    assert_eq!(
        heard(departed(here("W1AW", "percy"))),
        Some("*** percy has left channel 0.\n".into())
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
        member.attributes.personal = "Newington".into();
        member
    };

    assert_eq!(heard(changed(with_data(here("KZ2X", "dan")))), None);
    assert_eq!(
        heard(changed(with_data(here("KZ2X", "bob")))),
        Some("*** KZ2X is now bob.\n".into())
    );
    assert_eq!(heard(changed(here("KZ2X", "bob"))), None);
    assert_eq!(
        heard(changed(here("KZ2X", "dan"))),
        Some("*** KZ2X is now dan.\n".into()),
        "the first name again is a change too"
    );

    heard(Event::Arrived { topic: channel(0), member: here("VK2DOT", "") });
    assert_eq!(heard(changed(with_data(here("VK2DOT", "")))), None);
    assert_eq!(heard(changed(here("VK2DOT", "dot"))), Some("*** VK2DOT is now dot.\n".into()));

    let far = Member { node: Node::Remote("k0far".into()), ..here("N0CALL", "N0CALL") };
    heard(Event::Arrived { topic: channel(0), member: far.clone() });
    assert_eq!(heard(changed(with_data(far))), None);
}

#[test]
fn a_command_answers_to_any_prefix_of_its_name() {
    assert_eq!(command(b"who"), Ok(ConversCommands::Who));
    assert_eq!(command(b"wh"), Ok(ConversCommands::Who));
    assert_eq!(command(b"WHO"), Ok(ConversCommands::Who));
    assert_eq!(command(b"vers"), Ok(ConversCommands::Version));
    assert_eq!(command(b"?"), Ok(ConversCommands::Help));
    assert_eq!(command(b"help"), Ok(ConversCommands::Help));
    assert_eq!(command(b"p away"), Ok(ConversCommands::Personal("away".into())));
}

#[test]
fn a_prefix_two_commands_share_is_the_first_in_jnos_order() {
    assert_eq!(command(b"w"), Ok(ConversCommands::Who), "who is before write");
    assert_eq!(
        command(b"wr N7LEM hi"),
        Ok(ConversCommands::Message { who: called("N7LEM"), text: "hi".into() })
    );
    assert_eq!(command(b""), Ok(ConversCommands::Help), "the empty prefix is the first, ?");
}

#[test]
fn exit_and_quit_are_bye() {
    assert_eq!(command(b"e"), Ok(ConversCommands::Bye));
    assert_eq!(command(b"quit"), Ok(ConversCommands::Bye));
    assert_eq!(command(b"bye"), Ok(ConversCommands::Bye));
}

#[test]
fn channel_with_nothing_asks_and_with_a_word_moves() {
    assert_eq!(command(b"channel"), Ok(ConversCommands::Channel(None)));
    assert_eq!(command(b"channel 3"), Ok(ConversCommands::Channel(Some("3".into()))));
    assert_eq!(
        command(b"chan wx"),
        Ok(ConversCommands::Channel(Some("wx".into()))),
        "a channel may be named as well as numbered"
    );
}

#[test]
fn a_message_is_a_name_and_the_rest_of_the_line() {
    let copy =
        ConversCommands::Message { who: called("N7LEM"), text: "how copy? [over] /k".into() };
    assert_eq!(command(b"msg N7LEM how copy? [over] /k"), Ok(copy.clone()));
    assert_eq!(command(b"write N7LEM how copy? [over] /k"), Ok(copy), "write is msg");
}

#[test]
fn an_invitation_names_who_and_may_name_the_channel() {
    assert_eq!(
        command(b"invite n7lem"),
        Ok(ConversCommands::Invite { who: called("n7lem"), channel: None })
    );
    assert_eq!(
        command(b"i n7lem 3"),
        Ok(ConversCommands::Invite { who: called("n7lem"), channel: Some(Channel(3)) })
    );
}

#[test]
fn a_name_is_the_first_word_after_the_command_or_nothing() {
    assert_eq!(command(b"name"), Ok(ConversCommands::Name(None)));
    assert_eq!(command(b"n Hiram Percy"), Ok(ConversCommands::Name(Some(called("Hiram")))));
}

#[test]
fn a_word_that_is_no_command_is_refused() {
    assert_eq!(
        command(b"xyzzy").map_err(|shown| shown.to_bstring()),
        Err("*** Unknown command: xyzzy".into())
    );
}

mod properties {
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn any_line_is_a_command_or_is_refused(
            line in prop::collection::vec(any::<u8>(), 0..80),
        ) {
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

#[tokio::test]
async fn a_caller_is_told_of_what_chatd_did_not_answer_and_it_changes_nothing() {
    let (conferences, fake) = chatd_client::test_util::fake_conferences().await;
    let mut mode =
        ConversMode::join(conferences, id("W1AW"), conference(), Entry::Address).await.unwrap();
    assert_eq!(answered(&mut mode, "/name hiram").await, "*** You are hiram on channel 0.\n");
    fake.goes_away();
    for line in [
        "hello",
        "/msg dan hello",
        "/who",
        "/channel 3",
        "/name percy",
        "/personal QRL",
        "/invite dan",
    ] {
        assert_eq!(answered(&mut mode, line).await, "CONVERS is not available.\n", "{line}");
    }
    assert_eq!(answered(&mut mode, "/channel").await, "*** You are on channel 0.\n");
}
