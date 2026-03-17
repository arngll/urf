//! End-to-end round-trip test: frame bytes → HDLC encode → AFSK TX → demod → HDLC decode.
//!
//! Proves the entire stack works without any audio hardware.
//! Usage: cargo run -p testutil --release --bin roundtrip

use twl2::hdlc::HdlcDecoder;
use twl2::hdlc_encode::hdlc_encode;
use twmodem::afsk::Afsk1200Demod;
use twmodem::afsk::tx::Afsk1200Tx;
use twmodem::nrzi::NrziEncoder;

const MAX_FRAME: usize = 4096;
const SAMPLE_RATE: f32 = 48000.0;

/// Build an AX.25 UI frame (same as testutil's gen-hdlc-vectors).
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

/// HDLC encode to bits.
///
/// The JS-compatible HDLC encoder packs bits MSB-first into bytes.
/// We extract them in the same order for transmission.
fn hdlc_to_bits_msb(frame: &[u8]) -> Vec<bool> {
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

/// Convert data bits to NRZI symbols for AFSK TX.
fn data_bits_to_nrzi_symbols(bits: &[bool]) -> Vec<bool> {
    let mut enc = NrziEncoder::new();
    bits.iter().map(|&b| enc.encode(b)).collect()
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
        let hdlc_bits = hdlc_to_bits_msb(&original);

        // NRZI-encode the HDLC bits into symbols for AFSK TX.
        let nrzi_symbols = data_bits_to_nrzi_symbols(&hdlc_bits);

        // Build TX stream: preamble (alternating tones for demod lock) +
        // NRZI symbols + postamble.
        let mut symbols = Vec::new();
        // Preamble: alternating mark/space for DPLL lock.
        // Real AX.25 uses multiple 0x7E flags (~50-100 bytes).
        for i in 0..300 {
            symbols.push(i % 2 == 0);
        }
        symbols.extend(&nrzi_symbols);
        // Postamble.
        for i in 0..32 {
            symbols.push(i % 2 == 0);
        }

        // AFSK TX: symbols → audio samples (no internal NRZI, already done).
        let mut tx = Afsk1200Tx::new(SAMPLE_RATE);
        let samples = tx.encode_symbols(&symbols);

        // Demod: audio → recovered bits.
        let mut demod = Afsk1200Demod::new(SAMPLE_RATE);
        let recovered_bits = demod.process(&samples);

        // HDLC decode: bits → frame.
        let mut hdlc = HdlcDecoder::new();
        let mut buf = [0u8; MAX_FRAME];
        let mut decoded_frame = None;

        for bit in &recovered_bits {
            match hdlc.push_bit(*bit, &mut buf) {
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
            "recovered_bits": recovered_bits.len(),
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
