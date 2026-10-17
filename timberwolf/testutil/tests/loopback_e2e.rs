//! End-to-end loopback test: TX a frame through AFSK, loop it back
//! through the audio backend, demod it, and decode with HDLC.
//!
//! This tests the full stack without hardware: modem TX → loopback
//! → modem RX → NRZI → HDLC → frame.

use twaudio::backend::{AudioOutput, loopback_pair};

use twl2::hdlc::HdlcDecoder;
use twl2::hdlc_encode::hdlc_encode;
use twmodem::pipeline::{Pipeline, afsk_single_path};
use twmodem::afsk::tx::Afsk1200Tx;
use twmodem::nrzi::NrziDecoder;

const SAMPLE_RATE: f32 = 48000.0;
const MAX_FRAME: usize = 4096;
const CHUNK_SIZE: usize = 1024;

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

#[test]
fn loopback_afsk_hdlc() {
    let original = ax25_ui_frame("N0CALL", "CQ    ", b"Loopback test!");
    let hdlc_bits = hdlc_to_bits(&original);

    let mut tx_bits: Vec<bool> = (0..200).map(|i| i % 2 == 0).collect();
    tx_bits.extend(&hdlc_bits);
    tx_bits.extend((0..100).map(|i| i % 2 == 0));

    let mut tx = Afsk1200Tx::new(SAMPLE_RATE);
    let samples = tx.encode_bits(&tx_bits);

    // TX audio → loopback → RX.
    let (mut tx_out, mut rx_in) = loopback_pair(samples.len() + 1024);
    tx_out.write(&samples);

    // Demod + decode on the RX side.
    let mut demod = Pipeline::from_specs(&[afsk_single_path(SAMPLE_RATE)], SAMPLE_RATE);
    let mut nrzi = NrziDecoder::new();
    let mut hdlc = HdlcDecoder::new();
    let mut hdlc_buf = [0u8; MAX_FRAME];
    let mut decoded_frame = None;

    let mut audio_buf = [0.0f32; CHUNK_SIZE];
    loop {
        use twaudio::backend::AudioInput;
        let n = rx_in.read(&mut audio_buf);
        if n == 0 {
            break;
        }

        for &sym in &demod.process(&audio_buf[..n])[0] {
            let bit = nrzi.decode(sym);
            match hdlc.push_bit(bit, &mut hdlc_buf) {
                Ok(Some(frame)) => {
                    decoded_frame = Some(frame.to_vec());
                }
                Ok(None) => {}
                Err(_) => hdlc = HdlcDecoder::new(),
            }
        }

        if decoded_frame.is_some() {
            break;
        }
    }

    let frame = decoded_frame.expect("should decode a frame from loopback");
    assert_eq!(frame, original, "decoded frame should match original");
}
