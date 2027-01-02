// SPDX-License-Identifier: ISC

use zeromq::SocketSend;

use super::*;

#[test]
fn a_said_line_crosses_the_wire_unchanged() {
    let member = Member {
        callsign: "KZ2X".into(),
        node: Node::Seat(Seat(7)),
        attributes: Attributes {
            name: b"Andr\xE9".into(),
            qth: b"Li\xE8ge".into(),
            personal: b"\xE0 bient\xF4t".into(),
        },
    };
    let down = Down {
        at: Timestamp::constant(1_760_000_000, 0),
        origin: Node::Here,
        sequence: 3,
        event: Event::Said {
            topic: Topic::Chat(Room::new("General")),
            from: member,
            kind: Kind::Line,
            text: b"Tr\xE8s bien".into(),
            to: Some(b"Andr\xE9".into()),
        },
    };
    assert_eq!(Down::try_from(v1::Down::from(&down)).unwrap(), down);
}

#[test]
fn a_topic_and_what_it_is_about_cross_the_wire_as_their_octets() {
    let by =
        Member { callsign: "KZ2X".into(), node: Node::Here, attributes: Attributes::default() };
    let down = Down {
        at: Timestamp::constant(1_760_000_000, 0),
        origin: Node::Here,
        sequence: 3,
        event: Event::TopicSet {
            topic: Topic::Chat(Room::new(b"Fran\xE7ais")),
            by,
            text: b"Tr\xE8s bien".into(),
        },
    };
    assert_eq!(Down::try_from(v1::Down::from(&down)).unwrap(), down);
    let asked = v1::topic::Conference::Chat(b" Fran\xE7ais ".to_vec());
    let topic = Topic::try_from(v1::Topic { conference: Some(asked) }).unwrap();
    assert_eq!(topic, Topic::Chat(Room::new(b"Fran\xE7ais")));
}

#[test]
fn what_is_published_is_addressed_by_the_octets_of_a_topic_or_a_name() {
    let room = Topic::Chat(Room::new(b"Fran\xE7ais"));
    assert_eq!(Address::Topic(room).frame(), b"chat/Fran\xE7ais");
    let channel = Topic::Convers(Number(3));
    assert_eq!(Address::Topic(channel).frame(), b"convers/3");
    assert_eq!(Address::Station(b"andr\xE9".into()).frame(), b"to/ANDR\xE9/");
}

#[test]
fn a_seat_is_no_origin() {
    let member =
        Member { callsign: "KZ2X".into(), node: Node::Here, attributes: Attributes::default() };
    let down = Down {
        at: Timestamp::constant(1_760_000_000, 0),
        origin: Node::Seat(Seat(7)),
        sequence: 3,
        event: Event::Arrived { topic: Topic::Chat(Room::new("General")), member },
    };
    let refused = Down::try_from(v1::Down::from(&down)).unwrap_err();
    assert!(matches!(refused, Error::Malformed("origin")));
}

#[test]
fn a_user_crosses_the_wire_with_the_link_they_are_known_through_or_none_when_here() {
    let id = |text: &str| text.parse::<station::Id>().unwrap();
    let bob = User {
        id: id("G4ABC"),
        name: b"Andr\xE9".into(),
        qth: b"Li\xE8ge".into(),
        node: id("VK2DOT"),
        topic: Room::new("General"),
        via: Via::Link(LinkId(0)),
    };
    let wire = v1::User::from(&bob);
    let expected = v1::User {
        id: "G4ABC".into(),
        name: b"Andr\xE9".into(),
        qth: b"Li\xE8ge".into(),
        node: "VK2DOT".into(),
        topic: "General".into(),
        link: Some(0),
    };
    assert_eq!(wire, expected);
    assert_eq!(User::try_from(wire).unwrap(), bob);
    let here = User { via: Via::Local, ..bob };
    assert_eq!(v1::User::from(&here).link, None);
    assert_eq!(User::try_from(v1::User::from(&here)).unwrap(), here);
}

#[test]
fn a_descriptor_for_chat_is_numbered_one_and_one_for_convers_two() {
    assert_eq!((Conference::Chat.number(), Conference::Convers.number()), (1, 2));
    assert_eq!(Conference::try_from(3), Err(NotAConference(3)));
    assert_eq!(NotAConference(3).to_string(), "3 is the number of no conference");
}

#[tokio::test(start_paused = true)]
async fn a_subscription_is_given_up_after_five_seconds_when_nobody_publishes() {
    let directory = tempfile::tempdir().unwrap();
    let endpoint = format!("ipc://{}", directory.path().join("conferences.sock").display());
    let refused = Subscription::open(&endpoint, Conference::Chat, "KZ2X").await.err();
    let Some(Error::Events(zeromq::ZmqError::ConnectTimeout(after))) = refused else {
        panic!("not given up: {refused:?}")
    };
    assert_eq!(after, std::time::Duration::from_secs(5));
}

struct Counted {
    socket: SubSocket,
    reads: mpsc::UnboundedSender<()>,
}

#[tonic::async_trait]
impl SocketRecv for Counted {
    async fn recv(&mut self) -> zeromq::ZmqResult<ZmqMessage> {
        let _ = self.reads.send(());
        self.socket.recv().await
    }
}

fn joined(sequence: u64) -> Down {
    let member =
        Member { callsign: "KZ2X".into(), node: Node::Here, attributes: Attributes::default() };
    let event = Event::Arrived { topic: Topic::Chat(Room::new("General")), member };
    Down { at: Timestamp::constant(1_760_000_000, 0), origin: Node::Here, sequence, event }
}

#[tokio::test]
async fn a_subscriber_that_falls_behind_has_the_first_1000_events_and_loses_the_rest() {
    let directory = tempfile::tempdir().unwrap();
    let endpoint = format!("ipc://{}", directory.path().join("conferences.sock").display());
    let mut publisher = zeromq::XPubSocket::new();
    publisher.bind(&endpoint).await.unwrap();
    let mut socket = SubSocket::new();
    socket.subscribe("chat/").await.unwrap();
    socket.connect(&endpoint).await.unwrap();
    let request = publisher.recv().await.unwrap();
    assert_eq!(request.get(0).unwrap().as_ref(), b"\x01chat/");
    let (reads, mut read) = mpsc::unbounded_channel();
    let mut subscription = Subscription::over(Counted { socket, reads });

    let general = Address::Topic(Topic::Chat(Room::new("General")));
    for sequence in 1..=1025 {
        publisher.send(message(&general, &joined(sequence))).await.unwrap();
    }
    for _ in 1..=1026 {
        read.recv().await.unwrap();
    }

    for sequence in 1..=1000 {
        assert_eq!(subscription.next().await, Some(joined(sequence)));
    }
    publisher.send(message(&general, &joined(1026))).await.unwrap();
    assert_eq!(subscription.next().await, Some(joined(1026)));
}
