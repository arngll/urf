// SPDX-License-Identifier: ISC

//! Addresses as bytes and as text: HAM-64 addresses, callsigns and
//! stations, parsed without panicking, and what parses shows without
//! panicking.

#![no_main]

use libfuzzer_sys::fuzz_target;
use urf::types::arngll::HamAddr;
use urf::types::station;
use urf::types::station::Callsign;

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
