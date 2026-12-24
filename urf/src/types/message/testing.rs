// SPDX-License-Identifier: ISC

use jiff::Timestamp;

use super::{At, Bid, Destination, Header, Id, New, Type};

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
