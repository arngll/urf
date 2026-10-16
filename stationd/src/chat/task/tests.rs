// SPDX-License-Identifier: ISC

use std::time::Duration;

use super::super::engine::VERSION;
use super::*;
use crate::bus::Speaker;
use urf::chat::protocol::{self, Frame};
use urf::station::bus::{Attributes, Kind, Up};

const NOW: jiff::Timestamp = jiff::Timestamp::constant(1_760_000_000, 0);
const WITHIN: Duration = Duration::from_secs(5);
const ROOMY: Limits = Limits { limit: 1000, cap: 10_000, period: Duration::from_secs(3600) };

fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap()
}

struct Peer {
    circuit: Circuit,
    held: Vec<u8>,
}

impl Peer {
    async fn heard(&mut self) -> LinkMessage {
        loop {
            if let Some(at) = self.held.iter().position(|b| *b == b'\r') {
                let line: Vec<u8> = self.held.drain(..=at).collect();
                return LinkMessage::parse(&line[..at]).expect("a line");
            }
            match tokio::time::timeout(WITHIN, self.circuit.recv()).await {
                Ok(Ok(Received::Data(data))) => self.held.extend_from_slice(&data),
                other => panic!(
                    "the peer heard {other:?} after {:?}",
                    String::from_utf8_lossy(&self.held)
                ),
            }
        }
    }

    async fn until(&mut self, wanted: &LinkMessage) {
        let mut heard = Vec::new();
        loop {
            let next = self.heard().await;
            if next == *wanted {
                return;
            }
            heard.push(next);
            assert!(heard.len() < 32, "no {wanted:?} in {heard:?}");
        }
    }

    async fn says(&self, message: LinkMessage) {
        self.circuit.send(Bytes::from(message.encode())).await.unwrap();
    }
}

async fn member(bus: &Bus, call: &str) -> (Speaker, crate::bus::Receiver) {
    let (speaker, mut receiver) = bus.attach(id(call)).await.unwrap();
    let attributes = Attributes { name: call.to_owned(), ..Attributes::default() };
    speaker.say(Up::Join { topic: Topic::Chat(Room::default()), attributes });
    loop {
        let down = tokio::time::timeout(WITHIN, receiver.recv()).await.unwrap().unwrap().unwrap();
        if matches!(down.event, Event::Joined { .. }) {
            return (speaker, receiver);
        }
    }
}

async fn said_down(receiver: &mut crate::bus::Receiver) -> Down {
    loop {
        let down = tokio::time::timeout(WITHIN, receiver.recv()).await.unwrap().unwrap().unwrap();
        if matches!(down.event, Event::Said { .. }) {
            return down;
        }
    }
}

async fn said(receiver: &mut crate::bus::Receiver) -> (Where, Member, String) {
    let down = said_down(receiver).await;
    let Event::Said { from, text, .. } = down.event else { panic!("a line") };
    (down.origin, from, text)
}

#[tokio::test]
async fn a_line_said_here_crosses_the_chat_link_and_a_line_from_the_peer_is_heard_by_all() {
    let bus = Bus::spawn(Clock::fixed(NOW), ROOMY);
    let config = Config {
        node_id: id("N7LEM"),
        links: vec![super::super::engine::LinkCfg { id: id("VK2DOT"), alias: None }],
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    let chat = spawn(config, None, &bus, Clock::fixed(NOW), cancel.clone());
    let (near, far) = urf::circuit::pair(64);
    assert!(chat.answer(&id("VK2DOT"), near).await.is_ok());
    let mut peer = Peer { circuit: far, held: Vec::new() };
    peer.until(&LinkMessage::Handshake(format!("[BPQChatServer-{VERSION}]"))).await;
    peer.says(LinkMessage::Handshake("*RTL".into())).await;
    peer.until(&LinkMessage::Handshake("OK".into())).await;

    let (kz2x, mut to_kz2x) = member(&bus, "KZ2X").await;
    let (_w1aw, mut to_w1aw) = member(&bus, "W1AW").await;
    peer.until(&LinkMessage::Frame(protocol::frame_join(&id("N7LEM"), &id("W1AW"), "W1AW", "")))
        .await;

    peer.says(LinkMessage::Frame(protocol::frame_join(&id("VK2DOT"), &id("G4ABC"), "Bob", "UK")))
        .await;
    kz2x.say(Up::Say {
        topic: Topic::Chat(Room::default()),
        kind: Kind::Line,
        text: "hello the link".into(),
        to: None,
    });
    peer.until(&LinkMessage::Frame(protocol::frame_data(
        &id("N7LEM"),
        &id("KZ2X"),
        "hello the link",
    )))
    .await;

    let line: Frame = protocol::frame_data(&id("VK2DOT"), &id("G4ABC"), "hello from afar");
    peer.says(LinkMessage::Frame(line)).await;
    let bob = Member {
        callsign: "G4ABC".into(),
        node: Where::Remote("VK2DOT".into()),
        attributes: Attributes { name: "Bob".into(), qth: "UK".into(), personal: String::new() },
    };
    let heard = (Where::Remote("VK2DOT".into()), bob, "hello from afar".to_owned());
    assert_eq!(said(&mut to_kz2x).await, (Where::Here, here("KZ2X"), "hello the link".to_owned()));
    assert_eq!(said(&mut to_kz2x).await, heard);
    let first = said_down(&mut to_w1aw).await;
    let second = said_down(&mut to_w1aw).await;
    let Event::Said { text, .. } = &second.event else { panic!("a line") };
    assert_eq!((&second.origin, text.as_str()), (&heard.0, "hello from afar"));

    let (n7lem, mut to_n7lem) = member(&bus, "N7LEM").await;
    n7lem.say(Up::History { topic: Topic::Chat(Room::default()) });
    assert_eq!(said_down(&mut to_n7lem).await, first);
    assert_eq!(said_down(&mut to_n7lem).await, second);
    cancel.cancel();
}

fn here(call: &str) -> Member {
    Member {
        callsign: call.to_owned(),
        node: Where::Here,
        attributes: Attributes { name: call.to_owned(), ..Attributes::default() },
    }
}
