// SPDX-License-Identifier: ISC

//! Runs IEEE 802.15.4 chip acquisition and despreading on arbitrary f32
//! soft chips.

#![no_main]

use libfuzzer_sys::fuzz_target;
use timberwolf_fuzz::samples;
use twmodem::psk::dsss::receiver::Receiver;

fuzz_target!(|data: &[u8]| {
    let mut receiver = Receiver::default();
    for chip in samples(data) {
        let _ = receiver.push(chip);
    }
});
