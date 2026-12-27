// SPDX-License-Identifier: ISC

use super::*;

#[test]
fn a_said_line_crosses_the_wire_unchanged() {
    let member = Member {
        callsign: "KZ2X".into(),
        node: Node::Seat(Seat(7)),
        attributes: Attributes { name: "Dan".into(), ..Attributes::default() },
    };
    let down = Down {
        at: Timestamp::constant(1_760_000_000, 0),
        origin: Node::Here,
        sequence: 3,
        event: Event::Said {
            topic: Topic::Chat(Room::new("General")),
            from: member,
            kind: Kind::Line,
            text: "hello".into(),
            to: None,
        },
    };
    assert_eq!(Down::try_from(v1::Down::from(&down)).unwrap(), down);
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
        name: "Bob".into(),
        qth: "UK".into(),
        node: id("VK2DOT"),
        topic: Room::new("General"),
        via: Via::Link(LinkId(0)),
    };
    let wire = v1::User::from(&bob);
    let expected = v1::User {
        id: "G4ABC".into(),
        name: "Bob".into(),
        qth: "UK".into(),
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
