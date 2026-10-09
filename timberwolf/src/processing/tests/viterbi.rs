// SPDX-License-Identifier: ISC

use super::*;
use twmodem::psk::{Mode, tx::Tx};

const FRAME: &[u8] = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0Viterbi frames span audio chunks.";

fn signal(mode: Mode, rate: f32) -> Vec<f32> {
    let encoded = twmodem::framing::encode(FRAME, config::Framing::Hdlc).unwrap();
    let bytes: Vec<u8> = std::iter::repeat_n(0x7e, 128)
        .chain(encoded)
        .chain(std::iter::repeat_n(0x7e, 32))
        .collect();
    let bits: Vec<bool> = bytes
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |n| byte & (1 << n) != 0))
        .collect();
    let mut tx = Tx::new(
        rate,
        48000.0,
        0.25,
        65,
        twmodem::psk::coding::Code::ViterbiK7,
    )
    .mode(mode);
    tx.modulate(&bits)
        .iter()
        .flat_map(|iq| [iq.re, iq.im])
        .collect()
}

fn receive(mode: Mode, rate: f32, chunk: usize) -> Vec<Vec<u8>> {
    let (audio_tx, audio_rx) = crate::sync::channel::unbounded();
    for samples in signal(mode, rate).chunks(chunk) {
        audio_tx.send(Arc::from(samples)).unwrap();
    }
    drop(audio_tx);
    let (frame_tx, mut frame_rx) = broadcast::channel(16);
    let modulation = match mode {
        Mode::Qpsk => config::Modulation::Qpsk,
        Mode::Oqpsk => config::Modulation::Oqpsk,
        Mode::Bpsk => panic!("the daemon configures no BPSK channel"),
    };
    run_psk(
        "viterbi-test".into(),
        vec![config::Framing::Hdlc],
        48000,
        config::PskConfig {
            symbol_rate: rate,
            rrc_alpha: 0.25,
            fec: config::FecType::ViterbiK7,
            baseband: config::BasebandMode::Direct,
        },
        mode,
        modulation,
        audio_rx,
        frame_tx,
        Arc::new(Mutex::new(ChannelTelemetry::new())),
    );
    let mut frames = Vec::new();
    while let Ok(frame) = frame_rx.try_recv() {
        frames.push(frame.payload.to_vec());
    }
    frames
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
        assert_eq!(
            receive(mode, 16000.0, 2),
            vec![FRAME.to_vec()],
            "mode={mode:?}"
        );
    }
}

fn acquired_header(mode: Mode, rate: f32) -> usize {
    use twmodem::{
        iq::iq,
        psk::{quadrants::Quadrants, viterbi::ViterbiDecoder},
    };
    let expected: Vec<bool> = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61"
        .iter()
        .flat_map(|byte| (0..8).map(move |n| byte & (1 << n) != 0))
        .collect();
    let samples = signal(mode, rate);
    let iq: Vec<_> = samples
        .as_chunks::<2>()
        .0
        .iter()
        .map(|v| iq(v[0], v[1]))
        .collect();
    let mut demod = Quadrants::new(
        mode,
        rate,
        48000.0,
        0.25,
        twmodem::psk::coding::Code::ViterbiK7,
    );
    let mut matches = 0;
    demod.process(&iq, |_, symbols| {
        let pairs: Vec<_> = symbols.iter().map(|s| (s.llr[0], s.llr[1])).collect();
        let decoded = ViterbiDecoder::new().decode(&pairs);
        matches += decoded
            .windows(expected.len())
            .filter(|window| *window == expected)
            .count();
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
