// SPDX-License-Identifier: ISC

use bstr::ByteSlice as _;
use jiff::Timestamp;
use proptest::prelude::*;

use super::{
    Area, At, Bid, Destination, Entry, Header, Id, Name, New, Numbers, Originator, Recipient,
    Selection, Sender, Type,
};

pub const NOW: Timestamp = Timestamp::constant(1_700_000_000, 0);

pub fn recipient(text: impl AsRef<[u8]>) -> Recipient {
    Recipient::new(text).expect("an addressee")
}

pub fn sender(text: impl AsRef<[u8]>) -> Sender {
    Sender::new(text).expect("a sender")
}

pub fn originator(text: impl AsRef<[u8]>) -> Originator {
    Originator::parse(text).expect("a sender or an address after SMTP:")
}

pub fn station(to: impl AsRef<[u8]>, at: impl AsRef<[u8]>) -> Destination {
    Destination::Station { to: recipient(to), at: At::new(at) }
}

pub fn header(
    id: u32,
    msg_type: Type,
    from: impl AsRef<[u8]>,
    to: impl AsRef<[u8]>,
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

pub fn area(text: impl AsRef<[u8]>) -> Area {
    Area::parse(text).expect("the name of an area")
}

pub fn level() -> impl Strategy<Value = Vec<u8>> {
    let octet = any::<u8>().prop_filter("a slash ends a level", |octet| *octet != b'/');
    prop::collection::vec(octet, 1..9)
        .prop_map(|octets| octets.trim_ascii().to_ascii_uppercase())
        .prop_filter("a level is not blank", |level| !level.is_empty())
}

pub fn name(text: impl AsRef<[u8]>) -> Name {
    let (path, number) = text.as_ref().rsplit_once_str(b"/").expect("an area and a number");
    Name { area: area(path), number: crate::octets::parse(number).expect("a message's number") }
}

pub fn entry(listed_as: impl AsRef<[u8]>, header: Header) -> Entry {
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
        let numbers = Numbers::parse(name).expect("an area and its numbers");
        numbers.placed(&area("N7LEM"), &user)
    };
    Selection::Numbered(names.split_whitespace().map(placed).collect())
}
