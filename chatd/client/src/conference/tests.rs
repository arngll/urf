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
