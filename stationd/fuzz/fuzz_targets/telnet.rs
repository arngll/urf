// SPDX-License-Identifier: ISC

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| stationd::fuzz::telnet(data));
