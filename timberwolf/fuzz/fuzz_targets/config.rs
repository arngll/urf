// SPDX-License-Identifier: ISC

//! Parses arbitrary text as the daemon's KDL configuration.

#![no_main]

use libfuzzer_sys::fuzz_target;
use timberwolf::config::DaemonConfig;

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = DaemonConfig::parse(text);
    }
});
