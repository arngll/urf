// SPDX-License-Identifier: ISC

//! Feeds arbitrary f32 samples to the AFSK 1200 receiver in two calls. The
//! receiver has the production diversity paths and decodes HDLC, FX.25 and
//! IL2P. The first byte selects whether IL2P has its trailing CRC.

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
    let mut receiver = Afsk::new(&afsk_diversity_specs(SAMPLE_RATE), SAMPLE_RATE, &framings[..3]);
    let samples = samples(rest);
    let (first, second) = samples.split_at(samples.len() / 2);
    let _ = receiver.process(first);
    let _ = receiver.process(second);
});
