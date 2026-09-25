// SPDX-License-Identifier: MIT

use twl2::{hdlc::HdlcDecoder, hdlc_encode::hdlc_encode};
use twmodem::iq::Iq;
use twmodem::psk::{OqpskDemod, tx::QpskTx};

const FRAME: &[u8] = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0Recover PSK";

fn signal(phase: f32, frequency: f32, delay: usize) -> Vec<Iq> {
    let mut bytes = [0; 1024];
    let len = hdlc_encode(FRAME, &mut bytes).unwrap();
    let packet: Vec<u8> = std::iter::repeat_n(0x7e, 128)
        .chain(bytes[..len].iter().copied())
        .chain(std::iter::repeat_n(0x7e, 32))
        .collect();
    let bits: Vec<bool> = packet
        .iter()
        .flat_map(|b| (0..8).rev().map(move |n| b & (1 << n) != 0))
        .collect();
    let mut tx = QpskTx::new(1600.0, 48000.0, 0.25, 65, false);
    std::iter::repeat_n(Iq::default(), delay)
        .chain(
            tx.modulate(&bits)
                .iter()
                .enumerate()
                .map(|(n, sample)| sample * Iq::from_polar(1.0, phase + frequency * n as f32)),
        )
        .collect()
}

fn receive(samples: &[Iq], chunk: usize) -> Vec<Vec<u8>> {
    let mut demod = OqpskDemod::qpsk(1600.0, 48000.0);
    let mut hdlc = HdlcDecoder::new();
    let mut buffer = [0; 4096];
    let mut frames = Vec::new();
    for samples in samples.chunks(chunk) {
        for bit in demod.process_bits(samples) {
            match hdlc.push_bit(bit, &mut buffer) {
                Ok(Some(frame)) => frames.push(frame.to_vec()),
                Ok(None) => {}
                Err(_) => hdlc = HdlcDecoder::new(),
            }
        }
    }
    frames
}

#[test]
#[ignore]
fn clean_qpsk_recovers_the_exact_frame() {
    assert_eq!(receive(&signal(0.0, 0.0, 0), 1024), vec![FRAME.to_vec()]);
}

#[test]
#[ignore]
fn qpsk_recovers_phase_and_frequency_offset() {
    for frequency in [-0.0002, 0.0, 0.0002] {
        assert_eq!(
            receive(&signal(0.3, frequency, 0), 1024),
            vec![FRAME.to_vec()],
            "frequency={frequency}"
        );
    }
}

#[test]
#[ignore]
fn qpsk_recovers_all_sample_phases() {
    for delay in 0..30 {
        assert_eq!(
            receive(&signal(0.0, 0.0, delay), 1024),
            vec![FRAME.to_vec()],
            "delay={delay}"
        );
    }
}

#[test]
#[ignore]
fn qpsk_recovery_survives_single_sample_chunks() {
    assert_eq!(receive(&signal(0.3, 0.0002, 11), 1), vec![FRAME.to_vec()]);
}
