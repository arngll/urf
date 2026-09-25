// SPDX-License-Identifier: MIT

//! Addresses as bytes and as text: HAM-64 addresses, callsigns and
//! stations, parsed without panicking, and what parses shows without
//! panicking.

#![no_main]

use libfuzzer_sys::fuzz_target;
use protocol::Callsign;
use protocol::hamaddr::HamAddr;
use protocol::station;

fuzz_target!(|data: &[u8]| {
    if let Ok(address) = HamAddr::parse(data) {
        let _ = format!("{address} {address:?} {}", address.to_callsign());
    }
    if let Ok(text) = std::str::from_utf8(data) {
        if let Ok(address) = HamAddr::try_from_callsign(text) {
            let _ = format!("{address} {address:?}");
        }
        if let Ok(call) = Callsign::try_from(text) {
            let _ = format!("{call} {call:?}");
        }
        if let Ok(id) = station::Id::try_from(text) {
            let _ = format!("{id} {id:?}");
        }
    }
});
