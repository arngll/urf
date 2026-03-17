//! Generate a G3RUH 9600 baud WAV file from our TX encoder.
//! Then test: can Direwolf decode it?
//!
//! Usage: cargo run -p testutil --release --bin g3ruh-gen-wav -- /tmp/our_g3ruh.wav

use hound::{SampleFormat, WavSpec, WavWriter};
use std::env;
use twl2::hdlc_encode::hdlc_encode;
use twmodem::g3ruh::descrambler::G3ruhScrambler;
use twmodem::g3ruh::tx::G3ruh9600Tx;

const SAMPLE_RATE: u32 = 48000;

fn main() {
    let out_path = env::args()
        .nth(1)
        .unwrap_or_else(|| "/tmp/our_g3ruh.wav".to_string());

    // Build a simple AX.25 UI frame: WB2OSZ-15>TEST
    let frame = build_ax25_frame(
        "WB2OSZ",
        15,
        "TEST  ",
        0,
        b"Hello from timberwolf G3RUH TX!",
    );

    // HDLC encode.
    let mut hdlc_buf = [0u8; 4096];
    let hdlc_len = hdlc_encode(&frame, &mut hdlc_buf).expect("hdlc encode");
    let hdlc_bytes = &hdlc_buf[..hdlc_len];

    // Extract bits MSB-first (matching our HDLC encoder's packing).
    let mut hdlc_bits: Vec<bool> = Vec::new();
    for &byte in hdlc_bytes {
        for bit_idx in (0..8).rev() {
            hdlc_bits.push((byte >> bit_idx) & 1 != 0);
        }
    }

    // Scramble the HDLC bits with G3RUH scrambler.
    let mut scrambler = G3ruhScrambler::new();
    // Preamble: send some scrambled zeros for clock sync.
    let mut tx_bits: Vec<bool> = Vec::new();
    for _ in 0..200 {
        tx_bits.push(scrambler.scramble_bit(false));
    }
    // Scramble the HDLC frame bits.
    for &bit in &hdlc_bits {
        tx_bits.push(scrambler.scramble_bit(bit));
    }
    // Postamble.
    for _ in 0..100 {
        tx_bits.push(scrambler.scramble_bit(false));
    }

    // NRZ baseband → RRC-shaped audio via our TX encoder.
    // Actually, the TX encoder does scrambling internally. We need to
    // feed it the raw HDLC bits (pre-scramble).
    let mut tx = G3ruh9600Tx::new(SAMPLE_RATE as f32);

    // Build the full data: preamble + HDLC bits + postamble.
    let mut data_bits: Vec<bool> = Vec::new();
    // Preamble (zeros that scrambler turns into PN sequence).
    for _ in 0..200 {
        data_bits.push(false);
    }
    data_bits.extend(&hdlc_bits);
    for _ in 0..100 {
        data_bits.push(false);
    }

    let samples = tx.encode_bits(&data_bits);

    // Write WAV.
    let spec = WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut writer = WavWriter::create(&out_path, spec).expect("create wav");

    // Add some silence at start.
    for _ in 0..4800 {
        writer.write_sample(0i16).unwrap();
    }
    for &s in &samples {
        let sample_i16 = (s * 16000.0).clamp(-32767.0, 32767.0) as i16;
        writer.write_sample(sample_i16).unwrap();
    }
    // Silence at end.
    for _ in 0..4800 {
        writer.write_sample(0i16).unwrap();
    }
    writer.finalize().unwrap();

    let result = serde_json::json!({
        "output": out_path,
        "frame_bytes": frame.len(),
        "hdlc_bits": hdlc_bits.len(),
        "data_bits": data_bits.len(),
        "audio_samples": samples.len(),
        "sample_rate": SAMPLE_RATE,
    });
    println!("{}", serde_json::to_string_pretty(&result).unwrap());
}

fn build_ax25_frame(src: &str, src_ssid: u8, dst: &str, dst_ssid: u8, payload: &[u8]) -> Vec<u8> {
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
    frame.push(0x60 | ((dst_ssid & 0x0F) << 1) | 0x80);
    for ch in src.bytes() {
        frame.push(ch << 1);
    }
    frame.push(0x60 | ((src_ssid & 0x0F) << 1) | 0x01);
    frame.push(0x03);
    frame.push(0xF0);
    frame.extend_from_slice(payload);
    frame
}
