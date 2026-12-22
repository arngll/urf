// SPDX-License-Identifier: ISC

//! Feeds arbitrary complex samples (two f32 each) to the PSK receiver, with
//! all of its quadrant hypotheses, in two calls. Every framing is enabled.
//! The first byte selects QPSK or O-QPSK, 1600 or 16000 symbols a second,
//! the code, and whether IL2P has its trailing CRC.

#![no_main]

use libfuzzer_sys::fuzz_target;
use timberwolf_fuzz::{framings, samples, trailing_crc};
use twmodem::channel::receive::Psk;
use twmodem::iq::{Iq, iq};
use twmodem::psk::Mode;
use twmodem::psk::coding::Code;

fuzz_target!(|data: &[u8]| {
    let [selector, rest @ ..] = data else {
        return;
    };
    let mode = if selector & 2 == 0 { Mode::Qpsk } else { Mode::Oqpsk };
    let symbol_rate = if selector & 4 == 0 { 1600.0 } else { 16000.0 };
    let code = [Code::None, Code::ViterbiK7, Code::LdpcTc512][usize::from(selector >> 3) % 3];
    let framings = framings(trailing_crc(*selector));
    let mut receiver = Psk::new(mode, symbol_rate, 48000.0, 0.25, code, &framings);
    let samples = samples(rest);
    let (pairs, _) = samples.as_chunks::<2>();
    let samples: Vec<Iq> = pairs.iter().map(|&[i, q]| iq(i, q)).collect();
    let (first, second) = samples.split_at(samples.len() / 2);
    let _ = receiver.process(first);
    let _ = receiver.process(second);
});
