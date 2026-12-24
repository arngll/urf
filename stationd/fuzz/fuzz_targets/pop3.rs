// SPDX-License-Identifier: ISC

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| urf_pop3::fuzz::pop3(data));
