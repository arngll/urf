// SPDX-License-Identifier: ISC

use jiff::Timestamp;

use super::{
    Area, At, Bid, Destination, Entry, Header, Id, Name, New, Numbers, Originator, Recipient,
    Selection, Sender, Type,
};

pub const NOW: Timestamp = Timestamp::constant(1_700_000_000, 0);

pub fn recipient(text: &str) -> Recipient {
    Recipient::new(text).expect("an addressee")
}

pub fn sender(text: &str) -> Sender {
    Sender::new(text).expect("a sender")
}

pub fn originator(text: &str) -> Originator {
    Originator::parse(text).expect("a sender or an address after SMTP:")
}

pub fn station(to: &str, at: &str) -> Destination {
    Destination::Station { to: recipient(to), at: At::new(at) }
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
        from: originator(from),
        dst: station(to, ""),
        bid: Bid::assigned(id, &urf::station::testing::id("N7LEM")),
        subject: subject.into(),
        body_length: 0,
        created,
        read_at: None,
        forwarded_at: None,
        readable_at: Some(created),
        attachments: Vec::new(),
        killed: false,
        done: false,
    }
}

pub fn area(text: &str) -> Area {
    text.parse().expect("the name of an area")
}

pub fn name(text: &str) -> Name {
    let (path, number) = text.rsplit_once('/').expect("an area and a number");
    Name { area: area(path), number: number.parse().expect("a message's number") }
}

pub fn entry(listed_as: &str, header: Header) -> Entry {
    Entry { name: name(listed_as), header }
}

pub fn new_message(msg_type: Type, from: &str, to: &str, subject: &str, created: Timestamp) -> New {
    New {
        msg_type,
        from: originator(from),
        dst: station(to, ""),
        bid: None,
        subject: subject.into(),
        created,
        attachments: Vec::new(),
        held: false,
    }
}

pub fn selected(names: &str) -> Selection {
    let user = urf::station::testing::who("N7LEM");
    let placed = |name: &str| {
        let numbers: Numbers = name.parse().expect("an area and its numbers");
        numbers.placed(&area("N7LEM"), &user)
    };
    Selection::Numbered(names.split_whitespace().map(placed).collect())
}
