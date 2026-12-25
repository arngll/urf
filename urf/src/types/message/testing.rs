// SPDX-License-Identifier: ISC

use jiff::Timestamp;

use super::{At, Bid, Destination, Entry, Header, Id, Name, New, Numbers, Selection, Type};

pub const NOW: Timestamp = Timestamp::constant(1_700_000_000, 0);

pub fn station(to: &str, at: &str) -> Destination {
    Destination::Station { to: to.into(), at: At::new(at) }
}

pub fn header(
    id: u32,
    msg_type: Type,
    from: &str,
    to: &str,
    subject: &str,
    created: Timestamp,
) -> Header {
    let id = Id(id);
    Header {
        id,
        msg_type,
        from: from.into(),
        dst: station(to, ""),
        bid: Bid::assigned(id, &crate::types::station::testing::id("N7LEM")),
        subject: subject.into(),
        body_length: 0,
        created,
        read_at: None,
        forwarded_at: None,
        attachments: Vec::new(),
        killed: false,
        held: false,
        delivered: false,
    }
}

pub fn name(text: &str) -> Name {
    let (area, number) = text.rsplit_once('/').expect("an area and a number");
    Name { area: area.into(), number: number.parse().expect("a message's number") }
}

pub fn entry(listed_as: &str, header: Header) -> Entry {
    Entry { name: name(listed_as), header }
}

pub fn new_message(msg_type: Type, from: &str, to: &str, subject: &str, created: Timestamp) -> New {
    New {
        msg_type,
        from: from.into(),
        dst: station(to, ""),
        subject: subject.into(),
        created,
        ..Default::default()
    }
}

pub fn selected(names: &str) -> Selection {
    let user = crate::types::station::testing::who("N7LEM");
    let placed = |name: &str| {
        let numbers: Numbers = name.parse().expect("an area and its numbers");
        numbers.placed(&"N7LEM".into(), &user)
    };
    Selection::Numbered(names.split_whitespace().map(placed).collect())
}
