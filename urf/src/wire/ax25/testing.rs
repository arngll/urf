// SPDX-License-Identifier: ISC

use bytes::Bytes;

use super::{Effective, Received, Version};
use crate::station;
use crate::types::port;

pub fn effective(version: Version) -> Effective {
    Effective {
        version: Some(version),
        modulus: None,
        window: 4,
        n1: 256,
        paclen: 256,
        pid: 0xF0,
        compression: false,
    }
}

pub fn received(source: station::Id, destination: station::Id, pid: u8) -> Received {
    Received {
        port: port::Name::parse("vhf").expect("a port"),
        at: jiff::Timestamp::UNIX_EPOCH,
        source,
        destination,
        via: Vec::new(),
        pid,
        command: true,
        poll: false,
        info: Bytes::from_static(b"ip"),
        reception: None,
    }
}
