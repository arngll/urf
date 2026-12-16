// SPDX-License-Identifier: ISC

//! ROSE packets and their facilities, parsed without panicking, and
//! what parses shows without panicking.

#![no_main]

use libfuzzer_sys::fuzz_target;
use urf::codec::rose::facility::Facilities;
use urf::codec::rose::packet::Packet;

fuzz_target!(|data: &[u8]| {
    if let Ok(packet) = Packet::parse(data) {
        let _ = format!("{packet:?}");
    }
    if let Ok((facilities, _)) = Facilities::parse(data) {
        let _ = format!("{facilities:?}");
    }
});
