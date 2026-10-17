//! End-to-end round-trip integration tests.
//!
//! frame bytes → HDLC encode → AFSK TX → audio → AFSK demod → HDLC decode → frame bytes.

use twl2::hdlc::HdlcDecoder;
use twmodem::afsk::tx::Afsk1200Tx;
use twmodem::framing::{self, Framing};
use twmodem::nrzi::NrziDecoder;
use twmodem::pipeline::{Pipeline, afsk_single_path};

const MAX_FRAME: usize = 4096;
const SAMPLE_RATE: f32 = 48000.0;

fn round_trip(src: &str, dst: &str, payload: &[u8]) -> Option<Vec<u8>> {
    let original = testutil::ax25::ui(src, dst, payload);
    let hdlc_bits = framing::frame(&original, Framing::Hdlc).unwrap();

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
    let original = testutil::ax25::ui("N0CALL", "CQ", b"Hello");
    assert_eq!(round_trip("N0CALL", "CQ", b"Hello"), Some(original));
}

#[test]
fn round_trip_aprs_position() {
    let original = testutil::ax25::ui("W1AW", "APRS", b"!4903.50N/07201.75W-PHG2360");
    assert_eq!(round_trip("W1AW", "APRS", b"!4903.50N/07201.75W-PHG2360"), Some(original));
}

#[test]
fn round_trip_minimal_payload() {
    let original = testutil::ax25::ui("AB1CDE", "CD2EFG", b"X");
    assert_eq!(round_trip("AB1CDE", "CD2EFG", b"X"), Some(original));
}

#[test]
fn round_trip_100_byte_payload() {
    let payload = [0x55u8; 100];
    let original = testutil::ax25::ui("N0CALL", "N0CALL", &payload);
    assert_eq!(round_trip("N0CALL", "N0CALL", &payload), Some(original));
}

#[test]
fn round_trip_at_44100() {
    let sample_rate = 44100.0;
    let original = testutil::ax25::ui("N0CALL", "CQ", b"44100 Hz test");
    let hdlc_bits = framing::frame(&original, Framing::Hdlc).unwrap();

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
