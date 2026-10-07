// SPDX-License-Identifier: ISC

use super::*;
use twmodem::fec::ldpc::{self, LDPCCode};
use twmodem::psk::{Mode, tx::Tx};

const FRAME: &[u8] = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0LDPC frames span information blocks and audio chunks.";

fn signal(mode: Mode, rate: f32) -> Vec<f32> {
    let encoded = twmodem::framing::encode(FRAME, config::Framing::Hdlc).unwrap();
    let bytes: Vec<u8> = std::iter::repeat_n(0x7e, 128)
        .chain(encoded)
        .chain(std::iter::repeat_n(0x7e, 32))
        .collect();
    let marker = [0x03, 0x47, 0x76, 0xc7, 0x27, 0x28, 0x95, 0xb0];
    let mut wire = Vec::new();
    for chunk in bytes.chunks(32) {
        let mut block = [0; 32];
        block[..chunk.len()].copy_from_slice(chunk);
        wire.extend(marker);
        wire.extend(ldpc::encode(LDPCCode::TC512, &block));
    }
    wire.extend([0; 8]);
    let bits: Vec<bool> = wire
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |n| byte & (1 << n) != 0))
        .collect();
    let mut tx = Tx::new(rate, 48000.0, 0.25, 65, twmodem::psk::coding::Code::None).mode(mode);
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
        "ldpc-test".into(),
        vec![config::Framing::Hdlc],
        48000,
        config::PskConfig {
            symbol_rate: rate,
            rrc_alpha: 0.25,
            fec: config::FecType::LdpcTc512,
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
fn configured_ldpc_recovers_the_exact_frame_across_blocks() {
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
fn configured_ldpc_recovers_with_single_iq_sample_chunks() {
    for mode in [Mode::Qpsk, Mode::Oqpsk] {
        assert_eq!(
            receive(mode, 16000.0, 2),
            vec![FRAME.to_vec()],
            "mode={mode:?}"
        );
    }
}
