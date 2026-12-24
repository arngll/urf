// SPDX-License-Identifier: ISC

use super::*;
use twmodem::psk::{Mode, tx::Tx};

const FRAME: &[u8] = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0Quadrants preserve exact payloads.";

fn signal(mode: Mode, rate: f32, quadrant: usize, corrupt: bool) -> Vec<f32> {
    let mut encoded =
        twmodem::framing::encode(FRAME, config::Framing::Hdlc, config::FecLevelBit::Clear).unwrap();
    if corrupt {
        encoded[10] ^= 1;
    }
    let bytes: Vec<u8> = std::iter::repeat_n(0x7e, 128)
        .chain(encoded)
        .chain(std::iter::repeat_n(0x7e, 32))
        .collect();
    let bits: Vec<bool> = twl2::bits::msb_first(&bytes).collect();
    let mut tx = Tx::new(rate, 48000.0, 0.25, 65, twmodem::psk::coding::Code::None).mode(mode);
    tx.modulate(&bits)
        .iter()
        .flat_map(|iq| match quadrant {
            0 => [iq.re, iq.im],
            1 => [-iq.im, iq.re],
            2 => [-iq.re, -iq.im],
            3 => [iq.im, -iq.re],
            _ => unreachable!(),
        })
        .collect()
}

fn receive(mode: Mode, rate: f32, chunk: usize, quadrant: usize, corrupt: bool) -> Vec<Vec<u8>> {
    let psk = config::PskConfig {
        symbol_rate: rate,
        rrc_alpha: 0.25,
        fec: twmodem::psk::coding::Code::None,
        baseband: twaudio::iq_adapter::IqMode::Direct,
    };
    let modulation = match mode {
        Mode::Qpsk => config::ModulationConfig::Qpsk(psk),
        Mode::Oqpsk => config::ModulationConfig::Oqpsk(psk),
        Mode::Bpsk => panic!("the daemon configures no BPSK channel"),
    };
    received(&modulation, &[config::Framing::Hdlc], &signal(mode, rate, quadrant, corrupt), chunk)
        .into_iter()
        .map(|frame| frame.payload.to_vec())
        .collect()
}

fn recovers(quadrant: usize) {
    for mode in [Mode::Qpsk, Mode::Oqpsk] {
        for rate in [1600.0, 16000.0] {
            for chunk in [1024, 2] {
                assert_eq!(
                    receive(mode, rate, chunk, quadrant, false),
                    vec![FRAME.to_vec()],
                    "mode={mode:?}, rate={rate}, chunk={chunk}, quadrant={quadrant}"
                );
            }
        }
    }
}

#[test]
fn original_quadrant() {
    recovers(0);
}

#[test]
fn quarter_turn() {
    recovers(1);
}

#[test]
fn half_turn() {
    recovers(2);
}

#[test]
fn three_quarter_turn() {
    recovers(3);
}

#[test]
fn invalid_fcs_is_rejected_in_every_quadrant() {
    for quadrant in 0..4 {
        for mode in [Mode::Qpsk, Mode::Oqpsk] {
            assert_eq!(receive(mode, 16000.0, 1024, quadrant, true), Vec::<Vec<u8>>::new());
        }
    }
}
