// SPDX-License-Identifier: MIT

//! ARNGLL frames, beacons and MAC commands, parsed without panicking,
//! and what parses shows without panicking.

#![no_main]

use libfuzzer_sys::fuzz_target;
use protocol::arngll::FrameInfo;
use protocol::arngll::beacon::{Beacon, MacCommand};

fuzz_target!(|data: &[u8]| {
    if let Ok((info, payload)) = FrameInfo::parse(data) {
        let _ = format!("{info:?} {payload:?}");
    }
    if let Ok(beacon) = Beacon::parse(data) {
        let _ = format!("{beacon:?}");
    }
    if let Ok(command) = MacCommand::parse(data) {
        let _ = format!("{command:?}");
    }
});
