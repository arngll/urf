// SPDX-License-Identifier: MIT

use twl2::{hdlc::HdlcDecoder, hdlc_encode::hdlc_encode};
use twmodem::iq::{Iq, iq};
use twmodem::psk::{Mode, OqpskDemod, tx::Tx};

const FRAME: &[u8] = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0Offset QPSK";

fn bits() -> Vec<bool> {
    let mut bytes = [0; 1024];
    let len = hdlc_encode(FRAME, &mut bytes).unwrap();
    let packet: Vec<u8> = std::iter::repeat_n(0x7e, 128)
        .chain(bytes[..len].iter().copied())
        .chain(std::iter::repeat_n(0x7e, 32))
        .collect();
    packet
        .iter()
        .flat_map(|b| (0..8).rev().map(move |n| b & (1 << n) != 0))
        .collect()
}

fn independent_signal() -> Vec<Iq> {
    let mut tx = Tx::new(1600.0, 48000.0, 0.25, 65, twmodem::psk::coding::Code::None);
    let aligned = tx.modulate(&bits());
    aligned
        .iter()
        .enumerate()
        .map(|(n, s)| iq(s.re, n.checked_sub(15).map_or(0.0, |i| aligned[i].im)))
        .collect()
}

fn receive(signal: &[Iq], chunk_size: usize) -> Vec<Vec<u8>> {
    let mut demod = OqpskDemod::oqpsk(1600.0, 48000.0);
    let mut hdlc = HdlcDecoder::new();
    let mut buffer = [0; 4096];
    let mut frames = Vec::new();
    for chunk in signal.chunks(chunk_size) {
        for bit in demod.process_bits(chunk) {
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
fn independently_staggered_signal_decodes_the_exact_frame() {
    let signal = independent_signal();
    assert_eq!(receive(&signal, signal.len()), vec![FRAME.to_vec()]);
}

#[test]
fn staggered_receive_survives_single_sample_chunks() {
    assert_eq!(receive(&independent_signal(), 1), vec![FRAME.to_vec()]);
}

#[test]
fn offset_transmitter_and_receiver_recover_the_exact_frame() {
    let mut tx =
        Tx::new(1600.0, 48000.0, 0.25, 65, twmodem::psk::coding::Code::None).mode(Mode::Oqpsk);
    let signal = tx.modulate(&bits());
    assert_eq!(signal, independent_signal());
    assert_eq!(receive(signal, 1), vec![FRAME.to_vec()]);
}
