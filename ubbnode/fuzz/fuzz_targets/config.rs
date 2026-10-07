// SPDX-License-Identifier: ISC

#![no_main]

use libfuzzer_sys::fuzz_target;
use urf::config::schema::Owner;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else { return };
    for owner in [Owner::Either, Owner::Daemon, Owner::Node] {
        let _ = urf::config::parse_kdl_station_config_for(text, owner);
    }
    let _ = urf::config::parse_kdl_ttylinkd_config(text);
});
