//! End-to-end round-trip integration tests.
//!
//! frame bytes → HDLC encode → AFSK TX → audio → AFSK demod → HDLC decode → frame bytes.

use twl2::hdlc::HdlcDecoder;
use twl2::hdlc_encode::hdlc_encode;
use twmodem::afsk::tx::Afsk1200Tx;
use twmodem::nrzi::NrziDecoder;
use twmodem::pipeline::{Pipeline, afsk_single_path};

const MAX_FRAME: usize = 4096;
const SAMPLE_RATE: f32 = 48000.0;

fn ax25_ui_frame(src: &str, dst: &str, payload: &[u8]) -> Vec<u8> {
    fn pad6(s: &str) -> String {
        let mut out = s.to_string();
        while out.len() < 6 {
            out.push(' ');
        }
        out.truncate(6);
        out
    }
    let src = pad6(src);
    let dst = pad6(dst);
    let mut frame = Vec::new();
    for ch in dst.bytes() {
        frame.push(ch << 1);
    }
    frame.push(0xE0);
    for ch in src.bytes() {
        frame.push(ch << 1);
    }
    frame.push(0x61);
    frame.push(0x03);
    frame.push(0xF0);
    frame.extend_from_slice(payload);
    frame
}

fn hdlc_to_bits(frame: &[u8]) -> Vec<bool> {
    let mut buf = [0u8; MAX_FRAME];
    let len = hdlc_encode(frame, &mut buf).unwrap();
    let mut bits = Vec::new();
    for &byte in &buf[..len] {
        for bit_idx in (0..8).rev() {
            bits.push((byte >> bit_idx) & 1 != 0);
        }
    }
    bits
}

fn round_trip(src: &str, dst: &str, payload: &[u8]) -> Option<Vec<u8>> {
    let original = ax25_ui_frame(src, dst, payload);
    let hdlc_bits = hdlc_to_bits(&original);

    let mut tx_bits: Vec<bool> = (0..200).map(|i| i % 2 == 0).collect();
    tx_bits.extend(&hdlc_bits);
    tx_bits.extend((0..100).map(|i| i % 2 == 0));

    let mut tx = Afsk1200Tx::new(SAMPLE_RATE);
    let samples = tx.encode_bits(&tx_bits);

    let mut demod = Pipeline::from_specs(&[afsk_single_path(SAMPLE_RATE)], SAMPLE_RATE);
    let symbols = demod.process(&samples)[0].clone();

    let mut nrzi = NrziDecoder::new();
    let mut hdlc = HdlcDecoder::new();
    let mut buf = [0u8; MAX_FRAME];
    for &sym in &symbols {
        let bit = nrzi.decode(sym);
        match hdlc.push_bit(bit, &mut buf) {
            Ok(Some(frame)) => return Some(frame.to_vec()),
            Ok(None) => {}
            Err(_) => hdlc = HdlcDecoder::new(),
        }
    }
    None
}

#[test]
fn round_trip_short_payload() {
    let original = ax25_ui_frame("N0CALL", "CQ    ", b"Hello");
    assert_eq!(round_trip("N0CALL", "CQ    ", b"Hello"), Some(original));
}

#[test]
fn round_trip_aprs_position() {
    let original = ax25_ui_frame("W1AW", "APRS  ", b"!4903.50N/07201.75W-PHG2360");
    assert_eq!(round_trip("W1AW", "APRS  ", b"!4903.50N/07201.75W-PHG2360"), Some(original));
}

#[test]
fn round_trip_minimal_payload() {
    let original = ax25_ui_frame("AB1CDE", "CD2EFG", b"X");
    assert_eq!(round_trip("AB1CDE", "CD2EFG", b"X"), Some(original));
}

#[test]
fn round_trip_100_byte_payload() {
    let payload = [0x55u8; 100];
    let original = ax25_ui_frame("N0CALL", "N0CALL", &payload);
    assert_eq!(round_trip("N0CALL", "N0CALL", &payload), Some(original));
}

#[test]
fn round_trip_at_44100() {
    let sample_rate = 44100.0;
    let original = ax25_ui_frame("N0CALL", "CQ    ", b"44100 Hz test");
    let hdlc_bits = hdlc_to_bits(&original);

    let mut tx_bits: Vec<bool> = (0..200).map(|i| i % 2 == 0).collect();
    tx_bits.extend(&hdlc_bits);
    tx_bits.extend((0..100).map(|i| i % 2 == 0));

    let mut tx = Afsk1200Tx::new(sample_rate);
    let samples = tx.encode_bits(&tx_bits);

    let mut demod = Pipeline::from_specs(&[afsk_single_path(sample_rate)], sample_rate);
    let symbols = demod.process(&samples)[0].clone();

    let mut nrzi = NrziDecoder::new();
    let mut hdlc = HdlcDecoder::new();
    let mut buf = [0u8; MAX_FRAME];
    let mut decoded = None;
    for &sym in &symbols {
        let bit = nrzi.decode(sym);
        match hdlc.push_bit(bit, &mut buf) {
            Ok(Some(frame)) => {
                decoded = Some(frame.to_vec());
                break;
            }
            Ok(None) => {}
            Err(_) => hdlc = HdlcDecoder::new(),
        }
    }
    assert_eq!(decoded, Some(original));
}
