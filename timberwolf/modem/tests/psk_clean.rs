// SPDX-License-Identifier: ISC

use twl2::il2p::TrailingCrc;
use twmodem::channel::receive::{Event, Psk};
use twmodem::channel::{Modulation, Signal, Tx};
use twmodem::framing::{self, Framing};
use twmodem::iq::Iq;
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
/// its own, the bursts back to back with nothing in between, after `lead`
/// samples of silence.
fn decoded(
    mode: Mode,
    symbol_rate: f32,
    coding: Code,
    framing: Framing,
    lead: usize,
) -> Vec<Vec<u8>> {
    let modulation = Modulation::Psk {
        mode,
        symbol_rate,
        rrc_alpha: 0.25,
        coding,
    };
    let mut tx = Tx::new(modulation, SAMPLE_RATE);
    let bursts = frames().into_iter().flat_map(|frame| {
        let bits = framing::burst(
            &framing::preamble(framing, modulation, None),
            &[framing::frame(&frame, framing).unwrap()],
            &framing::tail(framing, modulation, None),
        );
        match tx.burst(&bits, framing) {
            Signal::Iq(samples) => samples,
            Signal::Real(_) => panic!("PSK transmits IQ"),
        }
    });
    let samples: Vec<_> = std::iter::repeat_n(Iq::default(), lead)
        .chain(bursts)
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
    for mode in [Mode::Bpsk, Mode::Qpsk, Mode::Oqpsk] {
        for coding in [Code::None, Code::ViterbiK7, Code::LdpcTc512] {
            for framing in [
                Framing::Hdlc,
                Framing::Fx25,
                Framing::Il2p(TrailingCrc::Absent),
            ] {
                assert_eq!(
                    decoded(mode, 1600.0, coding, framing, 0),
                    frames(),
                    "{mode:?} {framing:?}"
                );
            }
        }
    }
}

/// The start leads, one a sample through a symbol, at which an O-QPSK
/// Viterbi IL2P channel at `symbol_rate` loses a frame.
fn oqpsk_viterbi_il2p_short_leads(symbol_rate: f32, samples_per_symbol: usize) -> Vec<usize> {
    let framing = Framing::Il2p(TrailingCrc::Absent);
    (0..samples_per_symbol)
        .filter(|&lead| {
            decoded(Mode::Oqpsk, symbol_rate, Code::ViterbiK7, framing, lead) != frames()
        })
        .collect()
}

/// The loops can end the preamble a quarter turn off, and an O-QPSK
/// quarter turn pairs each Q rail with the next symbol's I rail.
#[test]
fn an_oqpsk_viterbi_il2p_channel_decodes_every_frame_from_every_start_sample() {
    assert_eq!(
        oqpsk_viterbi_il2p_short_leads(1600.0, 30),
        Vec::<usize>::new()
    );
}

/// Under K=7 coding IL2P's 0x55 preamble was a tone under O-QPSK's
/// stagger, along which the loops slid through the preamble and settled
/// as the sync word arrived; the coded preamble must carry timing.
#[test]
fn an_oqpsk_viterbi_il2p_channel_decodes_every_frame_from_every_start_sample_at_16000() {
    assert_eq!(
        oqpsk_viterbi_il2p_short_leads(16000.0, 3),
        Vec::<usize>::new()
    );
}

fn il2p_short_leads(mode: Mode, coding: Code) -> Vec<usize> {
    let framing = Framing::Il2p(TrailingCrc::Absent);
    (0..30)
        .filter(|&lead| decoded(mode, 1600.0, coding, framing, lead) != frames())
        .collect()
}

#[test]
fn a_clean_qpsk_1600_il2p_channel_decodes_every_frame_from_every_start_sample() {
    assert_eq!(
        il2p_short_leads(Mode::Qpsk, Code::None),
        Vec::<usize>::new()
    );
}

#[test]
fn a_clean_qpsk_1600_ldpc_il2p_channel_decodes_every_frame_from_every_start_sample() {
    assert_eq!(
        il2p_short_leads(Mode::Qpsk, Code::LdpcTc512),
        Vec::<usize>::new()
    );
}

#[test]
fn a_clean_oqpsk_1600_il2p_channel_decodes_every_frame_from_every_start_sample() {
    assert_eq!(
        il2p_short_leads(Mode::Oqpsk, Code::None),
        Vec::<usize>::new()
    );
}

#[test]
fn a_clean_oqpsk_1600_ldpc_il2p_channel_decodes_every_frame_from_every_start_sample() {
    assert_eq!(
        il2p_short_leads(Mode::Oqpsk, Code::LdpcTc512),
        Vec::<usize>::new()
    );
}
