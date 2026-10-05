// SPDX-License-Identifier: ISC

//! What the ukza binaries share: the node, the two modem-shaped
//! transports and the caller each have a main of their own, and this
//! library is the one place for what more than one of them needs.

#![warn(
    missing_docs,
    clippy::return_self_not_must_use,
    clippy::cast_lossless,
    clippy::manual_let_else,
    clippy::map_unwrap_or,
    clippy::single_match_else,
    clippy::unused_self,
    clippy::unnecessary_wraps,
    clippy::struct_excessive_bools,
    clippy::needless_pass_by_value
)]

pub mod dial;
pub mod fault;
pub mod listen;

/// A station as the session interface has it: the callsign as
/// text and the SSID as a number.
pub fn wire_station(id: protocol::station::Id) -> packet_api::Station {
    packet_api::Station {
        callsign: id.callsign().to_string(),
        ssid: u32::from(id.ssid().get()),
    }
}

#[cfg(test)]
mod tests;
