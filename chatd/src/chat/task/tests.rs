// SPDX-License-Identifier: ISC

use std::time::Duration;

use bstr::BString;

use super::super::server::VERSION;
use super::*;
use crate::chat::protocol::{self, Frame};
use crate::hub::ClientId;
use crate::hub::listening::{self, Listener};
use chatd_client::conference::{Attributes, Kind, Node as Where};

const NOW: jiff::Timestamp = jiff::Timestamp::constant(1_760_000_000, 0);

fn id(text: &str) -> station::Id {
    text.parse().unwrap()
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
            match self.circuit.recv().await {
                Received::Data(data) => self.held.extend_from_slice(&data),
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

fn general() -> Topic {
    Topic::Chat(Room::default())
}

async fn member(chat: &Handle, publisher: &Publisher, call: &str) -> Listener {
    let attributes = Attributes { name: call.into(), ..Attributes::default() };
    listening::member(chat.service(), publisher, &general(), call, attributes).await
}

fn said(down: Down) -> (Where, Member, BString) {
    let Event::Said { from, text, .. } = down.event else { panic!("a line") };
    (down.origin, from, text)
}

#[tokio::test]
async fn a_configured_link_and_a_node_heard_of_are_answered_and_nobody_else() {
    let config = Config {
        node_id: id("N7LEM"),
        alias: None,
        links: vec![super::super::server::LinkCfg { id: id("VK2DOT"), alias: None }],
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    let (_directory, publisher) = listening::publisher().await;
    let chat = spawn(config, None, publisher, Clock::fixed(NOW), cancel);
    assert!(chat.answers(&id("VK2DOT")).await);
    assert!(!chat.answers(&id("KB1XYZ")).await);
    assert!(!chat.answers(&id("W1AW")).await);

    let (near, far) = urf::circuit::pair(64);
    assert!(chat.answer(&id("VK2DOT"), near).await.is_ok());
    let mut peer = Peer { circuit: far, held: Vec::new() };
    peer.until(&LinkMessage::Handshake(format!("[BPQChatServer-{VERSION}]").into())).await;
    peer.says(LinkMessage::Handshake("*RTL".into())).await;
    peer.until(&LinkMessage::Handshake("OK".into())).await;
    let linked = protocol::frame_node_link(&id("VK2DOT"), &id("KB1XYZ"), None, "");
    peer.says(LinkMessage::Frame(linked)).await;
    let heard_of = async {
        while !chat.answers(&id("KB1XYZ")).await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), heard_of).await.expect("the node is heard of");
    assert!(!chat.answers(&id("W1AW")).await);
}

#[tokio::test]
async fn a_line_said_here_crosses_the_chat_link_and_a_line_from_the_peer_is_heard_by_all() {
    let (_directory, publisher) = listening::publisher().await;
    let config = Config {
        node_id: id("N7LEM"),
        alias: None,
        links: vec![super::super::server::LinkCfg { id: id("VK2DOT"), alias: None }],
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    let chat = spawn(config, None, publisher.clone(), Clock::fixed(NOW), cancel.clone());
    let (near, far) = urf::circuit::pair(64);
    assert!(chat.answer(&id("VK2DOT"), near).await.is_ok());
    let mut peer = Peer { circuit: far, held: Vec::new() };
    peer.until(&LinkMessage::Handshake(format!("[BPQChatServer-{VERSION}]").into())).await;
    peer.says(LinkMessage::Handshake("*RTL".into())).await;
    peer.until(&LinkMessage::Handshake("OK".into())).await;

    let mut kz2x = member(&chat, &publisher, "KZ2X").await;
    let mut w1aw = member(&chat, &publisher, "W1AW").await;
    peer.until(&LinkMessage::Frame(protocol::frame_join(&id("N7LEM"), &id("W1AW"), "W1AW", "")))
        .await;

    peer.says(LinkMessage::Frame(protocol::frame_join(&id("VK2DOT"), &id("G4ABC"), "Bob", "UK")))
        .await;
    kz2x.arrived("G4ABC").await;
    let text = "hello the link".into();
    let say =
        Request::Say { client: kz2x.client, topic: general(), kind: Kind::Line, text, to: None };
    chat.service().send(say).await;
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
        attributes: Attributes {
            name: "Bob".into(),
            qth: "UK".into(),
            personal: BString::default(),
        },
    };
    let heard = (Where::Remote("VK2DOT".into()), bob, "hello from afar".into());
    assert_eq!(
        said(kz2x.said().await),
        (Where::Here, here(kz2x.client, "KZ2X"), "hello the link".into())
    );
    assert_eq!(said(kz2x.said().await), heard);
    let first = w1aw.said().await;
    let second = w1aw.said().await;
    assert_eq!(said(second.clone()), heard);
    assert_eq!(chat.service().history(general()).await.unwrap(), [first, second]);
    cancel.cancel();
}

fn here(seat: ClientId, call: &str) -> Member {
    Member {
        callsign: call.into(),
        node: Where::Seat(seat),
        attributes: Attributes { name: call.into(), ..Attributes::default() },
    }
}

#[tokio::test(start_paused = true)]
async fn a_web_post_joins_its_poster_on_the_chat_link_and_the_timer_logs_them_out() {
    let config = Config {
        node_id: id("N7LEM"),
        alias: None,
        links: vec![super::super::server::LinkCfg { id: id("VK2DOT"), alias: None }],
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    let (_directory, publisher) = listening::publisher().await;
    let chat = spawn(config, None, publisher, Clock::fixed(NOW), cancel.clone());
    let (near, far) = urf::circuit::pair(64);
    assert!(chat.answer(&id("VK2DOT"), near).await.is_ok());
    let mut peer = Peer { circuit: far, held: Vec::new() };
    let keepalive =
        LinkMessage::Frame(protocol::frame_keepalive(&id("N7LEM"), &id("VK2DOT"), VERSION));
    peer.says(LinkMessage::Handshake("*RTL".into())).await;
    peer.until(&keepalive).await;
    let bob = protocol::frame_join(&id("VK2DOT"), &id("G4ABC"), "Bob", "UK");
    peer.says(LinkMessage::Frame(bob)).await;
    tokio::time::sleep(Duration::from_secs(1)).await;

    let post = Request::Post { caller: id("K9WEB"), topic: general(), text: "hello".into() };
    chat.service().send(post).await;

    let (node, poster) = (id("N7LEM"), id("K9WEB"));
    assert_eq!(
        [peer.heard().await, peer.heard().await, peer.heard().await, peer.heard().await],
        [
            keepalive.clone(),
            LinkMessage::Frame(protocol::frame_join(&node, &poster, "K9WEB", "")),
            LinkMessage::Frame(protocol::frame_topic(&node, &poster, "General")),
            LinkMessage::Frame(protocol::frame_data(&node, &poster, "hello")),
        ]
    );
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(
        [peer.heard().await, peer.heard().await],
        [LinkMessage::Frame(protocol::frame_leave(&node, &poster, "K9WEB", "")), keepalive]
    );
    cancel.cancel();
}

#[tokio::test(start_paused = true)]
async fn two_sessions_of_one_address_are_one_user_on_the_chat_link_until_the_last_leaves() {
    let config = Config {
        node_id: id("N7LEM"),
        alias: None,
        links: vec![super::super::server::LinkCfg { id: id("VK2DOT"), alias: None }],
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    let (_directory, publisher) = listening::publisher().await;
    let chat = spawn(config, None, publisher, Clock::fixed(NOW), cancel.clone());
    let (near, far) = urf::circuit::pair(64);
    assert!(chat.answer(&id("VK2DOT"), near).await.is_ok());
    let mut peer = Peer { circuit: far, held: Vec::new() };
    peer.says(LinkMessage::Handshake("*RTL".into())).await;
    peer.until(&LinkMessage::Frame(protocol::frame_keepalive(
        &id("N7LEM"),
        &id("VK2DOT"),
        VERSION,
    )))
    .await;
    let bob = protocol::frame_join(&id("VK2DOT"), &id("G4ABC"), "Bob", "UK");
    peer.says(LinkMessage::Frame(bob)).await;
    tokio::time::sleep(Duration::from_secs(1)).await;

    let dx = Topic::Chat(Room::new("DX"));
    let hiram = Attributes { name: "Hiram".into(), ..Attributes::default() };
    let service = chat.service();
    let first = service.seat(id("W1AW")).await.unwrap();
    let second = service.seat(id("W1AW")).await.unwrap();
    let say = |client, topic: &Topic, text: &str| Request::Say {
        client,
        topic: topic.clone(),
        kind: Kind::Line,
        text: text.into(),
        to: None,
    };
    service.join(first, general(), hiram.clone()).await.unwrap();
    service.join(second, dx.clone(), hiram).await.unwrap();
    service.send(say(first, &general(), "one")).await;
    service.send(say(second, &dx, "nobody at VK2DOT is in DX")).await;
    service.send(Request::Leave { client: second, topic: dx }).await;
    service.send(say(first, &general(), "two")).await;
    service.send(Request::Leave { client: first, topic: general() }).await;

    let (node, w1aw) = (id("N7LEM"), id("W1AW"));
    let expected = [
        protocol::frame_keepalive(&node, &id("VK2DOT"), VERSION),
        protocol::frame_join(&node, &w1aw, "Hiram", ""),
        protocol::frame_topic(&node, &w1aw, "General"),
        protocol::frame_topic(&node, &w1aw, "DX"),
        protocol::frame_topic(&node, &w1aw, "General"),
        protocol::frame_data(&node, &w1aw, "one"),
        protocol::frame_topic(&node, &w1aw, "DX"),
        protocol::frame_topic(&node, &w1aw, "General"),
        protocol::frame_data(&node, &w1aw, "two"),
        protocol::frame_leave(&node, &w1aw, "Hiram", ""),
    ];
    for frame in expected {
        assert_eq!(peer.heard().await, LinkMessage::Frame(frame));
    }
    cancel.cancel();
}

#[tokio::test]
async fn messages_queued_when_the_chat_stops_are_sent_on_a_link_before_it_closes() {
    let (cmd_tx, mut cmd_rx) = mpsc::channel(CMD_CHANNEL_CAPACITY);
    let (answer, answered) = mpsc::channel(1);
    let cancel = tokio_util::sync::CancellationToken::new();
    let task = LinkTask {
        link_id: LinkId(0),
        dst: id("VK2DOT"),
        local: id("N7LEM"),
        packet: None,
        cmd_tx,
        cancel: cancel.clone(),
        relink: Arc::default(),
        answered,
        backoff: Backoff::doubling(RETRY_BASE, RETRY_CAP),
        looped: Backoff::doubling(LOOPED_FIRST, LOOPED_AT_MOST),
        linked_at: None,
        rng: rand::make_rng(),
    };
    tokio::spawn(task.run());
    let Some(Command::MayDial { reply: _reply, .. }) = cmd_rx.recv().await else {
        panic!("the link asks to dial")
    };
    let (near, far) = urf::circuit::pair(4);
    assert!(answer.send(near).await.is_ok());
    let Some(Command::LinkAnswered { outbound, .. }) = cmd_rx.recv().await else {
        panic!("the link is up")
    };

    let one = LinkMessage::Frame(protocol::frame_data(&id("N7LEM"), &id("KZ2X"), "one"));
    let two = LinkMessage::Frame(protocol::frame_data(&id("N7LEM"), &id("KZ2X"), "two"));
    assert_eq!(outbound.push(Outbound::Message(one.clone())), Ok(()));
    assert_eq!(outbound.push(Outbound::Message(two.clone())), Ok(()));
    cancel.cancel();
    drop(outbound);

    let mut peer = Peer { circuit: far, held: Vec::new() };
    assert_eq!([peer.heard().await, peer.heard().await], [one, two]);
    assert_eq!(peer.circuit.recv().await, Received::Closed(urf::circuit::Close::normal()));
}
