// SPDX-License-Identifier: ISC

//! The AFSK 1200 receiver with the production diversity paths and every
//! framing, fed arbitrary f32 samples in two calls. The first byte
//! picks IL2P's trailing CRC.

#![no_main]

use libfuzzer_sys::fuzz_target;
use timberwolf_fuzz::{framings, samples, trailing_crc};
use twmodem::channel::receive::Afsk;
use twmodem::pipeline::afsk_diversity_specs;

const SAMPLE_RATE: f32 = 48000.0;

fuzz_target!(|data: &[u8]| {
    let [selector, rest @ ..] = data else {
        return;
    };
    let framings = framings(trailing_crc(*selector));
    let mut receiver = Afsk::new(
        &afsk_diversity_specs(SAMPLE_RATE),
        SAMPLE_RATE,
        &framings[..3],
    );
    let samples = samples(rest);
    let (first, second) = samples.split_at(samples.len() / 2);
    let _ = receiver.process(first);
    let _ = receiver.process(second);
});
