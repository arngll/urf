// SPDX-License-Identifier: ISC

//! Encodes the payload of a gRPC transmit request as the TX thread does: it
//! is framed, given the framing's preamble and tail, and modulated. The
//! first byte selects the modulation, the PSK mode and code, the framing,
//! whether IL2P has its trailing CRC, and IL2P's old FEC level bit. The
//! rest is the payload.

#![no_main]

use libfuzzer_sys::fuzz_target;
use timberwolf_fuzz::{framings, trailing_crc};
use twl2::il2p::FecLevelBit;
use twmodem::channel::{Modulation, Tx};
use twmodem::framing;
use twmodem::psk::Mode;
use twmodem::psk::coding::Code;

fn modulation(selector: u8) -> Modulation {
    match selector % 4 {
        0 => Modulation::Afsk1200,
        1 => Modulation::G3ruh9600,
        mode => Modulation::Psk {
            mode: if mode == 2 { Mode::Qpsk } else { Mode::Oqpsk },
            symbol_rate: 1600.0,
            rrc_alpha: 0.25,
            coding: [Code::None, Code::ViterbiK7, Code::LdpcTc512][usize::from(selector >> 5) % 3],
        },
    }
}

fuzz_target!(|data: &[u8]| {
    let [selector, payload @ ..] = data else {
        return;
    };
    let modulation = modulation(*selector);
    let framing = framings(trailing_crc(selector >> 4))[usize::from(selector >> 2) % 4];
    let fec_level_bit = if selector & 0x80 == 0 { FecLevelBit::Clear } else { FecLevelBit::Set };
    let Ok(frame) = framing::frame(payload, framing, fec_level_bit) else {
        return;
    };
    let bits = framing::burst(
        &framing::preamble(framing, modulation, None),
        &[frame],
        &framing::tail(framing, modulation, None),
    );
    let _ = Tx::new(modulation, 48000.0).burst(&bits, framing);
});
