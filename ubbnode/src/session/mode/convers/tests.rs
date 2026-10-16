// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use bytes::Bytes;
use urf::convers::protocol::Channel;
use urf::station::bus::{Attributes, Event, Kind, Topic, Up};
use urf::types::station;

use super::{BEHIND, Conference, ConversMode, Entry};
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
        mode.run(&mut tty, &mut state).await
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
    assert_eq!(running.await.unwrap(), Some(Leave::Back));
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
