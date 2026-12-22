// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;

use twmodem::channel::receive::{self, Event, Receiver};
use twmodem::channel::{Modulation, Signal, Tx};
use twmodem::framing::{self, Framing};
use twmodem::pipeline::afsk_diversity_specs;
use twmodem::psk::Mode;
use twmodem::psk::coding::Code;

const SAMPLE_RATE: f32 = 48000.0;

const FRAME: &[u8] =
    b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0One receiver for every modulation.";

/// Returns a burst of `FRAME` with `modulation`, followed by a second of
/// silence so that every receiver has time to finish decoding it.
fn burst(modulation: Modulation) -> Signal {
    let framing = Framing::Hdlc;
    let bits = framing::burst(
        &framing::preamble(framing, modulation, None),
        &[framing::frame(FRAME, framing).unwrap()],
        &framing::tail(framing, modulation, None),
    );
    let mut signal = Tx::new(modulation, SAMPLE_RATE).burst(&bits, framing);
    match &mut signal {
        Signal::Real(samples) => samples.resize(samples.len() + SAMPLE_RATE as usize, 0.0),
        Signal::Iq(samples) => {
            samples.resize(samples.len() + SAMPLE_RATE as usize, Default::default())
        }
    }
    signal
}

/// Returns the payloads that `receiver` decodes from `signal`, which it is
/// given 1024 samples at a time.  An AFSK receiver returns the frame once
/// for each path that decodes it.
fn decoded(receiver: &mut Receiver, signal: &Signal) -> Vec<Vec<u8>> {
    signal
        .chunks(1024)
        .flat_map(|samples| receiver.process(samples))
        .filter_map(|event| match event {
            Event::Decoded { payload, .. } => Some(payload.to_vec()),
            Event::Rejected(_) => None,
        })
        .collect()
}

const MODULATIONS: [Modulation; 3] = [
    Modulation::Afsk1200,
    Modulation::G3ruh9600,
    Modulation::Psk { mode: Mode::Qpsk, symbol_rate: 1600.0, rrc_alpha: 0.25, coding: Code::None },
];

fn unique(decoded: &[Vec<u8>]) -> BTreeSet<Vec<u8>> {
    decoded.iter().cloned().collect()
}

#[test]
fn a_receiver_built_from_each_modulation_decodes_what_its_transmitter_sends() {
    for modulation in MODULATIONS {
        let mut receiver = Receiver::new(modulation, SAMPLE_RATE, &[Framing::Hdlc]);
        let decoded = decoded(&mut receiver, &burst(modulation));
        assert_eq!(unique(&decoded), BTreeSet::from([FRAME.to_vec()]));
        if !matches!(modulation, Modulation::Afsk1200) {
            assert_eq!(decoded, [FRAME.to_vec()]);
        }
    }
}

#[test]
fn an_afsk_receiver_over_its_own_paths_decodes_what_the_transmitter_sends() {
    let mut receiver =
        Receiver::afsk(&afsk_diversity_specs(SAMPLE_RATE), SAMPLE_RATE, &[Framing::Hdlc]);
    let decoded = decoded(&mut receiver, &burst(Modulation::Afsk1200));
    assert_eq!(unique(&decoded), BTreeSet::from([FRAME.to_vec()]));
    assert!(decoded.len() > 1, "{} paths decoded", decoded.len());
}

#[test]
fn an_afsk_receiver_reports_each_diversity_path_s_frames_apart() {
    let mut receiver =
        receive::Afsk::new(&afsk_diversity_specs(SAMPLE_RATE), SAMPLE_RATE, &[Framing::Hdlc]);
    let Signal::Real(samples) = burst(Modulation::Afsk1200) else { unreachable!() };
    let mut paths: Vec<Vec<Vec<u8>>> = vec![Vec::new(); 10];
    for chunk in samples.chunks(1024) {
        for (path, events) in receiver.paths(chunk).into_iter().enumerate() {
            paths[path].extend(events.into_iter().filter_map(|event| match event {
                Event::Decoded { payload, .. } => Some(payload.to_vec()),
                Event::Rejected(_) => None,
            }));
        }
    }
    assert!(paths.iter().all(|decoded| decoded.is_empty() || *decoded == [FRAME.to_vec()]));
    assert!(paths.iter().filter(|decoded| !decoded.is_empty()).count() > 1, "{paths:?}");
}

#[test]
#[should_panic(expected = "the transmitter and receiver of one modulation share a domain")]
fn samples_of_the_other_domain_are_a_programming_error() {
    let mut receiver = Receiver::new(Modulation::Afsk1200, SAMPLE_RATE, &[Framing::Hdlc]);
    let _ =
        burst(MODULATIONS[2]).chunks(1024).flat_map(|samples| receiver.process(samples)).count();
}
