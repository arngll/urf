// SPDX-License-Identifier: ISC

//! Tests NinoTNC's differential PSK modes, using IL2P with the trailing
//! CRC, from the transmitter to the receiver at 7200 samples a second,
//! which is KK4HEJ's sample rate.

use twl2::il2p::TrailingCrc;
use twmodem::channel::receive::{Differential, Event};
use twmodem::channel::{Modulation, Signal, Tx};
use twmodem::framing::{self, Framing};
use twmodem::iq::Iq;
use twmodem::psk::differential::Map;

const SAMPLE_RATE: f32 = 7200.0;

const FRAMING: Framing = Framing::Il2p(TrailingCrc::Present);

/// BPSK 1200: 1200 symbols a second, RRC roll-off 0.9.
const BPSK: Modulation =
    Modulation::Differential { map: Map::Bpsk, symbol_rate: 1200.0, rrc_alpha: 0.9 };

/// Returns four 48-byte UI frames that differ in their first payload byte.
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

/// Returns the frames that are received when each frame is sent as a burst
/// of its own with a 50 ms preamble.  The bursts are back to back, after
/// `lead` samples of silence, on a carrier that is off by `offset_hz` and
/// turned by `phase` degrees.
fn decoded(modulation: Modulation, offset_hz: f32, phase: f32, lead: usize) -> Vec<Vec<u8>> {
    let sent = keyings(modulation, std::time::Duration::from_millis(50), 0);
    let turn = std::f32::consts::TAU * offset_hz / SAMPLE_RATE;
    let received: Vec<Iq> =
        std::iter::repeat_n(Iq::default(), lead)
            .chain(sent.into_iter().enumerate().map(|(n, sample)| {
                sample * Iq::from_polar(1.0, phase.to_radians() + turn * n as f32)
            }))
            .collect();
    receive(modulation, &received)
}

fn keyings(modulation: Modulation, tx_delay: std::time::Duration, gap: usize) -> Vec<Iq> {
    let mut tx = Tx::new(modulation, SAMPLE_RATE);
    frames()
        .into_iter()
        .flat_map(|frame| {
            let bits = framing::burst(
                &framing::preamble(FRAMING, modulation, Some(tx_delay)),
                &[framing::frame(&frame, FRAMING).unwrap()],
                &framing::tail(FRAMING, modulation, None),
            );
            let samples = match tx.burst(&bits, FRAMING) {
                Signal::Iq(samples) => samples,
                Signal::Real(_) => unreachable!("PSK transmits IQ"),
            };
            std::iter::repeat_n(Iq::default(), gap).chain(samples)
        })
        .collect()
}

fn receive(modulation: Modulation, received: &[Iq]) -> Vec<Vec<u8>> {
    let Modulation::Differential { map, symbol_rate, rrc_alpha } = modulation else {
        unreachable!("a differential modulation")
    };
    let mut rx = Differential::new(map, symbol_rate, SAMPLE_RATE, rrc_alpha, &[FRAMING]);
    let mut decoded: Vec<Vec<u8>> = received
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

fn lost_to_short_preambles_apart(
    modulation: Modulation,
    tx_delay: std::time::Duration,
    samples_per_symbol: usize,
) -> Vec<usize> {
    (0..3 * samples_per_symbol)
        .filter(|&gap| receive(modulation, &keyings(modulation, tx_delay, gap)) != frames())
        .collect()
}

/// Returns the starting conditions, as (offset, phase, lead), from which
/// `modulation` loses a frame.  It tries each carrier offset in `offsets`,
/// with phases every 45 degrees and every start sample within a symbol of
/// `samples_per_symbol`.
fn losses(
    modulation: Modulation,
    offsets: &[f32],
    samples_per_symbol: usize,
) -> Vec<(f32, u16, usize)> {
    let mut lost = Vec::new();
    for &offset in offsets {
        for phase in (0..360).step_by(45) {
            for lead in 0..samples_per_symbol {
                if decoded(modulation, offset, f32::from(phase), lead) != frames() {
                    lost.push((offset, phase, lead));
                }
            }
        }
    }
    lost
}

#[test]
fn bpsk_1200_decodes_every_frame_from_any_carrier_phase_offset_and_start() {
    assert_eq!(losses(BPSK, &[-25.0, 0.0, 25.0], 6), Vec::new());
}

/// QPSK 3600: 1800 symbols a second, RRC roll-off 0.3.
const QPSK: Modulation =
    Modulation::Differential { map: Map::Qpsk, symbol_rate: 1800.0, rrc_alpha: 0.3 };

#[test]
fn qpsk_3600_decodes_every_frame_from_any_carrier_phase_offset_and_start() {
    assert_eq!(losses(QPSK, &[-25.0, 0.0, 25.0], 4), Vec::new());
}

#[test]
fn bpsk_1200_decodes_keyings_without_tx_delay_a_fraction_of_a_symbol_apart() {
    assert_eq!(
        lost_to_short_preambles_apart(BPSK, std::time::Duration::ZERO, 6),
        Vec::<usize>::new()
    );
}

#[test]
fn qpsk_3600_decodes_keyings_with_5_ms_tx_delay_a_fraction_of_a_symbol_apart() {
    assert_eq!(
        lost_to_short_preambles_apart(QPSK, std::time::Duration::from_millis(5), 4),
        Vec::<usize>::new()
    );
}
