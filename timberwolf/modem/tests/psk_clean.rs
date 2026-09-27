// SPDX-License-Identifier: ISC

use twl2::il2p::TrailingCrc;
use twmodem::channel::receive::{Event, Psk};
use twmodem::channel::{Modulation, Signal, Tx};
use twmodem::framing::{self, Framing};
use twmodem::psk::Mode;
use twmodem::psk::coding::Code;

const SAMPLE_RATE: f32 = 48000.0;

/// Four 48-byte UI frames, each told apart by its first payload byte.
fn frames() -> Vec<Vec<u8>> {
    (0..4u8)
        .map(|index| {
            let mut frame =
                b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0".to_vec();
            frame.push(index);
            frame.extend((0..31u8).map(|byte| byte.wrapping_mul(37).wrapping_add(index)));
            frame
        })
        .collect()
}

/// The frames the receiver decodes from each frame sent as a burst of
/// its own, the bursts back to back with nothing in between.
fn decoded(mode: Mode, symbol_rate: f32, coding: Code, framing: Framing) -> Vec<Vec<u8>> {
    let modulation = Modulation::Psk {
        mode,
        symbol_rate,
        rrc_alpha: 0.25,
        coding,
    };
    let mut tx = Tx::new(modulation, SAMPLE_RATE);
    let samples: Vec<_> = frames()
        .iter()
        .flat_map(|frame| {
            let bits = framing::burst(
                &framing::preamble(framing, modulation.bit_rate(), None),
                &[framing::frame(frame, framing).unwrap()],
                &framing::tail(framing, modulation.bit_rate(), None),
            );
            match tx.burst(&bits, framing) {
                Signal::Iq(samples) => samples,
                Signal::Real(_) => panic!("PSK transmits IQ"),
            }
        })
        .collect();
    let mut rx = Psk::new(mode, symbol_rate, SAMPLE_RATE, 0.25, coding, &[framing]);
    let mut decoded: Vec<Vec<u8>> = samples
        .chunks(1024)
        .flat_map(|chunk| rx.process(chunk))
        .filter_map(|event| match event {
            Event::Decoded { payload, .. } => Some(payload.to_vec()),
            Event::Rejected(_) => None,
        })
        .collect();
    decoded.sort();
    decoded.dedup();
    decoded
}

#[test]
fn a_clean_1600_symbol_a_second_channel_decodes_every_frame() {
    for mode in [Mode::Qpsk, Mode::Oqpsk] {
        for coding in [Code::None, Code::ViterbiK7, Code::LdpcTc512] {
            for framing in [
                Framing::Hdlc,
                Framing::Fx25,
                Framing::Il2p(TrailingCrc::Absent),
            ] {
                assert_eq!(
                    decoded(mode, 1600.0, coding, framing),
                    frames(),
                    "{mode:?} {framing:?}"
                );
            }
        }
    }
}
