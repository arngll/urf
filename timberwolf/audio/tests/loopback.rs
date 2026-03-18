//! End-to-end loopback test: TX a frame, receive it back through the
//! audio engine using the in-memory loopback backend.

use twaudio::backend::{AudioBackend, LoopbackBackend, loopback_pair};
use twaudio::channel::{Channel, ChannelConfig, Modulation, ReceivedFrame};
use twaudio::telemetry::FramingType;

use twl2::hdlc_encode::hdlc_encode;
use twmodem::afsk::tx::Afsk1200Tx;

const SAMPLE_RATE: f32 = 48000.0;
const MAX_FRAME: usize = 4096;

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

/// HDLC encode and extract bits.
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
    // Build a frame and TX-encode it.
    let original = ax25_ui_frame("N0CALL", "CQ    ", b"Loopback test!");
    let hdlc_bits = hdlc_to_bits(&original);

    // Preamble + HDLC bits + postamble.
    let mut tx_bits: Vec<bool> = (0..200).map(|i| i % 2 == 0).collect();
    tx_bits.extend(&hdlc_bits);
    tx_bits.extend((0..100).map(|i| i % 2 == 0));

    // AFSK TX encode.
    let mut tx = Afsk1200Tx::new(SAMPLE_RATE);
    let samples = tx.encode_bits(&tx_bits);

    // Set up loopback: TX audio → loopback buffer → RX channel.
    let (mut tx_out, rx_in) = loopback_pair(samples.len() + 1024);

    // Write TX audio to the loopback.
    use twaudio::backend::AudioOutput;
    tx_out.write(&samples);

    // Create RX channel with loopback input.
    let config = ChannelConfig {
        id: "test".into(),
        sample_rate: SAMPLE_RATE as u32,
        modulation: Modulation::Afsk1200,
        framing: vec![FramingType::Hdlc],
    };

    // Placeholder output (unused in RX-only test).
    let backend = LoopbackBackend::new(1024);
    let dummy_out = backend
        .open_output(
            "test",
            &twaudio::backend::StreamConfig {
                sample_rate: SAMPLE_RATE as u32,
                channels: 1,
            },
        )
        .unwrap();
    let mut channel = Channel::new(config, Box::new(rx_in), dummy_out);

    // Process until we get a frame or run out of audio.
    let mut all_frames: Vec<ReceivedFrame> = Vec::new();
    for _ in 0..100 {
        let frames = channel.process_chunk();
        all_frames.extend(frames);
        if !all_frames.is_empty() {
            break;
        }
    }

    assert!(
        !all_frames.is_empty(),
        "Should decode at least one frame from loopback"
    );
    assert_eq!(
        all_frames[0].data.as_ref(),
        &original[..],
        "Decoded frame should match original"
    );
    assert_eq!(all_frames[0].framing, FramingType::Hdlc);

    // Check telemetry.
    let telem = channel.telemetry_snapshot();
    assert_eq!(
        telem.frames_decoded.get(&FramingType::Hdlc),
        Some(&1),
        "Telemetry should show 1 HDLC frame"
    );
}
