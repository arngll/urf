// SPDX-License-Identifier: ISC

//! The G3RUH 9600 receiver with every framing, fed arbitrary f32
//! samples in two calls. The first byte picks IL2P's trailing CRC.

#![no_main]

use libfuzzer_sys::fuzz_target;
use timberwolf_fuzz::{framings, samples, trailing_crc};
use twmodem::channel::receive::G3ruh;

fuzz_target!(|data: &[u8]| {
    let [selector, rest @ ..] = data else {
        return;
    };
    let framings = framings(trailing_crc(*selector));
    let mut receiver = G3ruh::new(48000.0, &framings[..3]);
    let samples = samples(rest);
    let (first, second) = samples.split_at(samples.len() / 2);
    let _ = receiver.process(first);
    let _ = receiver.process(second);
});
