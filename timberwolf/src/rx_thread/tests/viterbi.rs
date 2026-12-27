// SPDX-License-Identifier: ISC

use super::*;
use twmodem::psk::{Mode, tx::Tx};

const FRAME: &[u8] = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0Viterbi frames span audio chunks.";

fn signal(mode: Mode, rate: f32) -> Vec<f32> {
    let encoded = hdlc_octets(FRAME);
    let bytes: Vec<u8> = std::iter::repeat_n(0x7e, 128)
        .chain(encoded)
        .chain(std::iter::repeat_n(0x7e, 32))
        .collect();
    let bits: Vec<bool> = twl2::bits::msb_first(&bytes).collect();
    let mut tx = Tx::new(rate, 48000.0, 0.25, 65, twmodem::psk::coding::Code::ViterbiK7).mode(mode);
    let mut samples = tx.modulate(&bits).to_vec();
    samples.extend_from_slice(tx.finish());
    samples.iter().flat_map(|iq| [iq.re, iq.im]).collect()
}

fn receive(mode: Mode, rate: f32, chunk: usize) -> Vec<Vec<u8>> {
    let psk = config::PskConfig {
        symbol_rate: rate,
        rrc_alpha: 0.25,
        fec: twmodem::psk::coding::Code::ViterbiK7,
        baseband: twaudio::iq_adapter::IqMode::Direct,
    };
    let modulation = match mode {
        Mode::Qpsk => config::ModulationConfig::Qpsk(psk),
        Mode::Oqpsk => config::ModulationConfig::Oqpsk(psk),
        Mode::Bpsk => panic!("the daemon configures no BPSK channel"),
    };
    received(&modulation, &[config::Framing::Hdlc], &signal(mode, rate), chunk)
        .into_iter()
        .map(|frame| frame.payload.to_vec())
        .collect()
}

#[test]
fn configured_viterbi_recovers_the_exact_frame_across_blocks() {
    for mode in [Mode::Qpsk, Mode::Oqpsk] {
        for rate in [1600.0, 16000.0] {
            assert_eq!(
                receive(mode, rate, 1024),
                vec![FRAME.to_vec()],
                "mode={mode:?}, rate={rate}"
            );
        }
    }
}

#[test]
fn configured_viterbi_recovers_with_single_iq_sample_chunks() {
    for mode in [Mode::Qpsk, Mode::Oqpsk] {
        assert_eq!(receive(mode, 16000.0, 2), vec![FRAME.to_vec()], "mode={mode:?}");
    }
}

fn acquired_header(mode: Mode, rate: f32) -> usize {
    use twmodem::{
        iq::iq,
        psk::{quadrants::Quadrants, viterbi::ViterbiDecoder},
    };
    let expected: Vec<bool> = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61"
        .iter()
        .flat_map(|&byte| twl2::bits::lsb_first_of(byte))
        .collect();
    let samples = signal(mode, rate);
    let iq: Vec<_> = samples.as_chunks::<2>().0.iter().map(|v| iq(v[0], v[1])).collect();
    let mut demod =
        Quadrants::new(mode, rate, 48000.0, 0.25, twmodem::psk::coding::Code::ViterbiK7);
    let mut matches = 0;
    demod.process(&iq, |_, symbols| {
        let pairs: Vec<_> = symbols.iter().map(|s| (s.llr[0], s.llr[1])).collect();
        let decoded = ViterbiDecoder::new().decode(&pairs);
        matches += decoded.windows(expected.len()).filter(|window| *window == expected).count();
    });
    matches
}

#[test]
fn qpsk_acquires_the_literal_header_after_coded_flags() {
    assert_eq!(acquired_header(Mode::Qpsk, 16000.0), 1);
}

#[test]
fn oqpsk_acquires_the_literal_header_after_coded_flags() {
    assert_eq!(acquired_header(Mode::Oqpsk, 16000.0), 2);
}

#[test]
fn coded_header_control_at_1600_symbols_per_second() {
    assert_eq!(acquired_header(Mode::Qpsk, 1600.0), 1);
    assert_eq!(acquired_header(Mode::Oqpsk, 1600.0), 2);
}
