// SPDX-License-Identifier: ISC

use super::*;
use twmodem::psk::{Mode, tx::Tx};

fn signal(chip_offset: usize, sample_offset: usize) -> Vec<f32> {
    let words: [u32; 34] = [
        0xd9c3522e, 0xd9c3522e, 0xd9c3522e, 0xd9c3522e, 0xd9c3522e, 0xd9c3522e, 0xd9c3522e,
        0xd9c3522e, 0x9c3522ed, 0x7b8c9607, 0x77b8c960, 0xd9c3522e, 0xed9c3522, 0x22ed9c35,
        0x2ed9c352, 0x22ed9c35, 0x22ed9c35, 0x22ed9c35, 0x522ed9c3, 0x22ed9c35, 0x3522ed9c,
        0x22ed9c35, 0xc3522ed9, 0x22ed9c35, 0x9c3522ed, 0x22ed9c35, 0x8c96077b, 0x22ed9c35,
        0xb8c96077, 0x22ed9c35, 0xb8c96077, 0x2ed9c352, 0xed9c3522, 0x77b8c960,
    ];
    let chips: Vec<bool> = std::iter::repeat_n(false, chip_offset)
        .chain(
            words
                .iter()
                .flat_map(|word| (0..32).map(move |bit| word & (1 << bit) != 0)),
        )
        .chain(std::iter::repeat_n(false, 128))
        .collect();
    let mut tx =
        Tx::new(16000.0, 48000.0, 0.25, 65, twmodem::psk::coding::Code::None).mode(Mode::Oqpsk);
    std::iter::repeat_n(0.0, 2 * sample_offset)
        .chain(tx.modulate(&chips).iter().flat_map(|iq| [iq.re, iq.im]))
        .collect()
}

fn receive(signal: &[f32], chunk: usize) -> Vec<Vec<u8>> {
    let (audio_tx, audio_rx) = crate::sync::channel::unbounded();
    for samples in signal.chunks(chunk) {
        audio_tx.send(Arc::from(samples)).unwrap();
    }
    drop(audio_tx);
    let (frame_tx, mut frame_rx) = broadcast::channel(16);
    run_psk(
        "dsss-test".into(),
        vec![config::Framing::Ieee802154],
        48000,
        config::PskConfig {
            symbol_rate: 16000.0,
            rrc_alpha: 0.25,
            fec: config::FecType::None,
            baseband: config::BasebandMode::Direct,
        },
        Mode::Oqpsk,
        config::Modulation::Oqpsk,
        audio_rx,
        frame_tx,
        Arc::new(Mutex::new(ChannelTelemetry::new())),
        Arc::new(AtomicBool::new(false)),
    );
    let mut frames = Vec::new();
    while let Ok(frame) = frame_rx.try_recv() {
        assert_eq!(frame.framing, modem_api::Framing::Ieee802154 as i32);
        frames.push(frame.payload.to_vec());
    }
    frames
}

#[test]
fn dsss_recovers_the_exact_frame_at_every_chip_phase() {
    for offset in 0..32 {
        assert_eq!(
            receive(&signal(offset, 0), 1024),
            vec![b"123456789".to_vec()],
            "chip offset={offset}"
        );
    }
}

#[test]
fn dsss_recovers_the_exact_frame_across_iq_chunks_and_sample_phases() {
    for offset in 0..3 {
        assert_eq!(
            receive(&signal(11, offset), 2),
            vec![b"123456789".to_vec()],
            "sample offset={offset}"
        );
    }
}
