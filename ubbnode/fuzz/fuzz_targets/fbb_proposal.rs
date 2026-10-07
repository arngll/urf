// SPDX-License-Identifier: ISC

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| ubbnode::fuzz::fbb_proposal(data));
