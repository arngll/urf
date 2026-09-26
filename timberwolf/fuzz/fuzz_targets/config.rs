// SPDX-License-Identifier: ISC

//! The daemon's KDL configuration parsed from arbitrary text.

#![no_main]

use libfuzzer_sys::fuzz_target;
use timberwolf::config::DaemonConfig;

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = DaemonConfig::parse(text);
    }
});
