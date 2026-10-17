//! End-to-end round-trip test: frame bytes → HDLC encode → AFSK TX → demod → HDLC decode.
//!
//! Proves the entire stack works without any audio hardware.
//! Usage: cargo run -p testutil --release --bin roundtrip

use twl2::hdlc::HdlcDecoder;
use twl2::hdlc_encode::hdlc_encode;
use twmodem::afsk::tx::Afsk1200Tx;
use twmodem::nrzi::NrziDecoder;
use twmodem::pipeline::{Pipeline, afsk_single_path};

const MAX_FRAME: usize = 4096;
const SAMPLE_RATE: f32 = 48000.0;

/// Build an AX.25 UI frame.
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
    frame.push(0xE0); // dst SSID, command bit set
    for ch in src.bytes() {
        frame.push(ch << 1);
    }
    frame.push(0x61); // src SSID, last address, response bit clear
    frame.push(0x03); // UI control
    frame.push(0xF0); // PID no layer 3
    frame.extend_from_slice(payload);
    frame
}

/// Extract bits from HDLC-encoded bytes (MSB-first per byte).
fn hdlc_to_bits(frame: &[u8]) -> Vec<bool> {
    let mut buf = [0u8; MAX_FRAME];
    let len = hdlc_encode(frame, &mut buf).expect("encode");
    let mut bits = Vec::new();
    for &byte in &buf[..len] {
        for bit_idx in (0..8).rev() {
            bits.push((byte >> bit_idx) & 1 != 0);
        }
    }
    bits
}

fn main() {
    let test_frames = vec![
        ("N0CALL", "CQ    ", b"Hello, world!".as_slice()),
        ("W1AW", "APRS  ", b"!4903.50N/07201.75W-PHG2360"),
        ("AB1CDE", "CD2EFG", b"Short"),
        ("N0CALL", "N0CALL", &[0x55u8; 100]),
    ];

    let mut results = Vec::new();

    for (src, dst, payload) in &test_frames {
        let original = ax25_ui_frame(src, dst, payload);

        // HDLC encode → bit stream.
        let hdlc_bits = hdlc_to_bits(&original);

        // Build TX data: preamble + HDLC bits + postamble.
        // All are treated as "data bits" — the TX does NRZI encoding
        // internally, and the demod's NRZI decoder undoes it.
        // Alternating 0/1 preamble → alternating tones after NRZI → DPLL lock.
        let mut tx_bits = Vec::new();
        for i in 0..200 {
            tx_bits.push(i % 2 == 0);
        }
        tx_bits.extend(&hdlc_bits);
        for i in 0..100 {
            tx_bits.push(i % 2 == 0);
        }

        // AFSK TX: data bits → NRZI → audio.
        let mut tx = Afsk1200Tx::new(SAMPLE_RATE);
        let samples = tx.encode_bits(&tx_bits);

        // Demod: audio → raw symbols.
        let mut demod = Pipeline::from_specs(&[afsk_single_path(SAMPLE_RATE)], SAMPLE_RATE);
        let recovered_symbols = demod.process(&samples)[0].clone();

        // NRZI decode + HDLC decode: symbols → data bits → frame.
        let mut nrzi = NrziDecoder::new();
        let mut hdlc = HdlcDecoder::new();
        let mut buf = [0u8; MAX_FRAME];
        let mut decoded_frame = None;

        for &sym in &recovered_symbols {
            let bit = nrzi.decode(sym);
            match hdlc.push_bit(bit, &mut buf) {
                Ok(Some(frame)) => {
                    decoded_frame = Some(frame.to_vec());
                    break;
                }
                Ok(None) => {}
                Err(_) => {
                    hdlc = HdlcDecoder::new();
                }
            }
        }

        let success = decoded_frame.as_ref() == Some(&original);
        results.push(serde_json::json!({
            "src": src,
            "dst": dst.trim(),
            "payload_len": payload.len(),
            "original_len": original.len(),
            "hdlc_bits": hdlc_bits.len(),
            "audio_samples": samples.len(),
            "recovered_bits": recovered_symbols.len(),
            "decoded": decoded_frame.is_some(),
            "match": success,
        }));
    }

    let json = serde_json::to_string_pretty(&results).expect("json");
    println!("{json}");

    let all_match = results.iter().all(|r| r["match"].as_bool() == Some(true));
    if !all_match {
        eprintln!("SOME ROUND-TRIPS FAILED");
        std::process::exit(1);
    }
}
