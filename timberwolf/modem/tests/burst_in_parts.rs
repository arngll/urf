// SPDX-License-Identifier: ISC

use twmodem::channel::{Modulation, Signal, Tx};
use twmodem::framing::Framing;
use twmodem::psk::{Mode, coding::Code, differential::Map};

const MODES: [Mode; 3] = [Mode::Bpsk, Mode::Qpsk, Mode::Oqpsk];
const CODES: [Code; 3] = [Code::None, Code::ViterbiK7, Code::LdpcTc512];

fn modulations() -> Vec<(String, Modulation)> {
    let psk = MODES.into_iter().flat_map(|mode| {
        CODES.map(|coding| {
            let modulation =
                Modulation::Psk { mode, symbol_rate: 16000.0, rrc_alpha: 0.25, coding };
            (format!("{mode:?} with {coding}"), modulation)
        })
    });
    let differential = [Map::Bpsk, Map::Qpsk].map(|map| {
        let modulation = Modulation::Differential { map, symbol_rate: 1200.0, rrc_alpha: 0.9 };
        (format!("differential {map:?}"), modulation)
    });
    [("AFSK".to_owned(), Modulation::Afsk1200), ("G3RUH".to_owned(), Modulation::G3ruh9600)]
        .into_iter()
        .chain(psk)
        .chain(differential)
        .collect()
}

fn samples(signal: Signal) -> Vec<f32> {
    match signal {
        Signal::Real(samples) => samples,
        Signal::Iq(samples) => samples.iter().flat_map(|sample| [sample.re, sample.im]).collect(),
    }
}

fn bits(count: usize) -> Vec<bool> {
    (0..count).map(|n| (n * 7 + 3) % 11 < 5).collect()
}

#[test]
fn a_burst_modulated_in_parts_is_the_burst_modulated_whole() {
    let bits = bits(1400);
    for (name, modulation) in modulations() {
        let whole = samples(Tx::new(modulation, 48000.0).burst(&bits, Framing::Hdlc));
        for part in [8, 24, 256, 1000] {
            let mut tx = Tx::new(modulation, 48000.0);
            let mut sent: Vec<f32> = bits
                .chunks(part)
                .flat_map(|bits| samples(tx.modulate(bits, Framing::Hdlc)))
                .collect();
            sent.extend(samples(tx.finish()));
            assert!(sent == whole, "{name} in parts of {part} bits");
        }
    }
}

#[test]
fn a_coded_burst_begins_afresh_after_the_one_before_it() {
    let (first, second) = (bits(700), bits(300));
    for mode in MODES {
        for coding in CODES {
            let modulation =
                Modulation::Psk { mode, symbol_rate: 16000.0, rrc_alpha: 0.25, coding };
            let mut tx = Tx::new(modulation, 48000.0);
            tx.modulate(&first, Framing::Hdlc);
            tx.finish();
            let after = samples(tx.burst(&second, Framing::Hdlc));
            let alone = samples(Tx::new(modulation, 48000.0).burst(&second, Framing::Hdlc));
            assert!(after == alone, "{mode:?} with {coding}");
        }
    }
}
