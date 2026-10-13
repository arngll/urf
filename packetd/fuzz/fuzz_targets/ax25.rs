// SPDX-License-Identifier: ISC

//! AX.25 frames off the air, at either modulus: parsed without
//! panicking, and what parses shows without panicking.

#![no_main]

use libfuzzer_sys::fuzz_target;
use protocol::ax25::frame::{Addressed, Frame};
use urf_protocol::ax25::Modulus;

fuzz_target!(|data: &[u8]| {
    for modulus in [Modulus::Mod8, Modulus::Mod128] {
        if let Ok(frame) = Frame::parse_with_modulus(data, modulus) {
            let _ = format!("{frame:?}");
            let _ = frame.encode();
        }
    }
    if let Ok(addressed) = Addressed::parse(data) {
        let _ = format!("{addressed:?}");
        let _ = addressed.encode();
    }
});
