// SPDX-License-Identifier: ISC

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else { return };
    let _ = urf::config::parse_kdl_station_config(text);
    let _ = urf::config::parse_kdl_ttylinkd_config(text);
});
