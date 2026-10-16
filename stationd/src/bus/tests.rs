// SPDX-License-Identifier: ISC

use std::time::Duration;

use super::*;
use crate::backlog::{Limits, Overrun};
use urf::chat::message::Topic as Room;
use urf::station::bus::Kind;

const NOW: Timestamp = Timestamp::constant(1_760_000_000, 0);

fn general() -> Topic {
    Topic::Chat(Room::new("General"))
}

fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap()
}

fn here(callsign: &str, name: &str) -> Member {
    Member {
        callsign: callsign.to_owned(),
        node: Node::Here,
        attributes: Attributes { name: name.to_owned(), ..Attributes::default() },
    }
}

fn named(name: &str) -> Attributes {
    Attributes { name: name.to_owned(), ..Attributes::default() }
}

fn down(sequence: u64, event: Event) -> Down {
    Down { at: NOW, origin: Node::Here, sequence, event }
}

async fn next(receiver: &mut Receiver) -> Down {
    tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await
        .expect("a message within five seconds")
        .expect("the bus is there")
        .expect("the reader keeps up")
}

async fn quiet(receiver: &mut Receiver) {
    assert!(
        tokio::time::timeout(Duration::from_millis(100), receiver.recv()).await.is_err(),
        "nothing more is heard"
    );
}

const LIMITS: Limits = Limits { limit: 4, cap: 8, period: Duration::from_secs(60) };

fn bus() -> Bus {
    Bus::spawn(Clock::fixed(NOW), LIMITS)
}

#[tokio::test]
async fn two_members_hear_each_other_join_speak_and_leave_in_one_order() {
    let bus = bus();
    let (kz2x, mut to_kz2x) = bus.attach(id("KZ2X")).await.unwrap();
    let (n7lem, mut to_n7lem) = bus.attach(id("N7LEM-7")).await.unwrap();

    kz2x.say(Up::Join { topic: general(), attributes: named("Dan") });
    assert_eq!(
        next(&mut to_kz2x).await,
        down(1, Event::Joined { topic: general(), members: vec![here("KZ2X", "Dan")] })
    );

    n7lem.say(Up::Join { topic: general(), attributes: named("Lem") });
    assert_eq!(
        next(&mut to_kz2x).await,
        down(2, Event::Arrived { topic: general(), member: here("N7LEM-7", "Lem") })
    );
    assert_eq!(
        next(&mut to_n7lem).await,
        down(
            2,
            Event::Joined {
                topic: general(),
                members: vec![here("KZ2X", "Dan"), here("N7LEM-7", "Lem")]
            }
        )
    );

    kz2x.say(Up::Say { topic: general(), kind: Kind::Line, text: "hello".into(), to: None });
    let said = down(
        3,
        Event::Said {
            topic: general(),
            from: here("KZ2X", "Dan"),
            kind: Kind::Line,
            text: "hello".into(),
            to: None,
        },
    );
    assert_eq!(next(&mut to_kz2x).await, said);
    assert_eq!(next(&mut to_n7lem).await, said);

    drop(kz2x);
    assert_eq!(
        next(&mut to_n7lem).await,
        down(4, Event::Departed { topic: general(), member: here("KZ2X", "Dan") })
    );
    quiet(&mut to_n7lem).await;
}

#[tokio::test]
async fn a_line_is_from_the_sessions_caller_whatever_it_calls_itself() {
    let bus = bus();
    let (kz2x, mut to_kz2x) = bus.attach(id("KZ2X")).await.unwrap();
    kz2x.say(Up::Join { topic: general(), attributes: named("N7LEM") });
    next(&mut to_kz2x).await;
    kz2x.say(Up::Say { topic: general(), kind: Kind::Action, text: "waves".into(), to: None });
    let Event::Said { from, .. } = next(&mut to_kz2x).await.event else { panic!("a line said") };
    assert_eq!(from, here("KZ2X", "N7LEM"));
}

fn line(text: &str) -> Up {
    Up::Say { topic: general(), kind: Kind::Line, text: text.to_owned(), to: None }
}

#[tokio::test(start_paused = true)]
async fn a_reader_held_at_its_limit_past_the_period_is_disconnected_and_departs() {
    let bus = bus();
    let (n7lem, mut to_n7lem) = bus.attach(id("N7LEM")).await.unwrap();
    let (kz2x, mut to_kz2x) = bus.attach(id("KZ2X")).await.unwrap();
    n7lem.say(Up::Join { topic: general(), attributes: named("Lem") });
    kz2x.say(Up::Join { topic: general(), attributes: named("Dan") });
    kz2x.say(line("one"));
    kz2x.say(line("two"));
    for _ in 0..3 {
        next(&mut to_kz2x).await;
    }
    tokio::time::advance(Duration::from_secs(60)).await;
    kz2x.say(line("three"));
    next(&mut to_kz2x).await;
    tokio::time::advance(Duration::from_secs(16)).await;
    assert_eq!(
        next(&mut to_kz2x).await,
        down(6, Event::Departed { topic: general(), member: here("N7LEM", "Lem") })
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), to_n7lem.recv()).await,
        Ok(Some(Err(Overrun)))
    );
    assert_eq!(tokio::time::timeout(Duration::from_secs(5), to_n7lem.recv()).await, Ok(None));
}

#[tokio::test]
async fn a_reader_reaching_its_cap_is_disconnected_at_once() {
    let bus = bus();
    let (n7lem, mut to_n7lem) = bus.attach(id("N7LEM")).await.unwrap();
    let (kz2x, mut to_kz2x) = bus.attach(id("KZ2X")).await.unwrap();
    n7lem.say(Up::Join { topic: general(), attributes: named("Lem") });
    kz2x.say(Up::Join { topic: general(), attributes: named("Dan") });
    next(&mut to_kz2x).await;
    for n in 0..6 {
        kz2x.say(line(&n.to_string()));
        next(&mut to_kz2x).await;
    }
    assert_eq!(
        next(&mut to_kz2x).await,
        down(9, Event::Departed { topic: general(), member: here("N7LEM", "Lem") })
    );
    assert_eq!(to_n7lem.recv().await, Some(Err(Overrun)));
}

#[tokio::test]
async fn a_private_line_reaches_its_member_on_any_topic_and_the_sender_only() {
    let bus = bus();
    let (kz2x, mut to_kz2x) = bus.attach(id("KZ2X")).await.unwrap();
    let (n7lem, mut to_n7lem) = bus.attach(id("N7LEM")).await.unwrap();
    let (w1aw, mut to_w1aw) = bus.attach(id("W1AW")).await.unwrap();
    let hf = Topic::Chat(Room::new("hf"));
    kz2x.say(Up::Join { topic: general(), attributes: named("Dan") });
    w1aw.say(Up::Join { topic: general(), attributes: named("Hiram") });
    n7lem.say(Up::Join { topic: hf.clone(), attributes: named("Lem") });
    next(&mut to_kz2x).await;
    next(&mut to_kz2x).await;
    next(&mut to_w1aw).await;
    next(&mut to_n7lem).await;

    kz2x.say(Up::Say {
        topic: general(),
        kind: Kind::Line,
        text: "psst".into(),
        to: Some("n7lem".into()),
    });
    let said = down(
        3,
        Event::Said {
            topic: general(),
            from: here("KZ2X", "Dan"),
            kind: Kind::Line,
            text: "psst".into(),
            to: Some("n7lem".into()),
        },
    );
    assert_eq!(next(&mut to_n7lem).await, said);
    assert_eq!(next(&mut to_kz2x).await, said);
    quiet(&mut to_w1aw).await;
}

#[tokio::test]
async fn a_component_hears_what_is_said_here_and_speaks_for_remote_members() {
    let bus = bus();
    let mut chat = bus.component(Conference::Chat);
    let (kz2x, mut to_kz2x) = bus.attach(id("KZ2X")).await.unwrap();
    kz2x.say(Up::Join { topic: general(), attributes: named("Dan") });
    next(&mut to_kz2x).await;
    assert_eq!(
        chat.recv().await,
        Some(Heard::Down(Box::new(down(
            1,
            Event::Arrived { topic: general(), member: here("KZ2X", "Dan") }
        ))))
    );

    let remote = Member {
        callsign: "G8BPQ".into(),
        node: Node::Remote("G8BPQ-2".into()),
        attributes: named("John"),
    };
    let at = Timestamp::constant(1_759_999_999, 0);
    let arrived = chat
        .publish(Published {
            at,
            node: "G8BPQ-2".into(),
            event: Event::Arrived { topic: general(), member: remote.clone() },
        })
        .await
        .unwrap();
    assert_eq!(
        arrived,
        Down {
            at,
            origin: Node::Remote("G8BPQ-2".into()),
            sequence: 2,
            event: Event::Arrived { topic: general(), member: remote.clone() }
        }
    );
    assert_eq!(next(&mut to_kz2x).await, arrived);
    kz2x.say(Up::Members { topic: general() });
    assert_eq!(
        next(&mut to_kz2x).await,
        down(2, Event::Joined { topic: general(), members: vec![remote, here("KZ2X", "Dan")] })
    );
    kz2x.say(Up::History { topic: general() });
    let Some(Heard::HistoryAsked { client, topic }) = chat.recv().await else {
        panic!("history asked")
    };
    assert_eq!(topic, general());
    chat.replay(client, vec![arrived.clone()]);
    assert_eq!(next(&mut to_kz2x).await, arrived);
}
