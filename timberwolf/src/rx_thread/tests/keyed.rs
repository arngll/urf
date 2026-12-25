// SPDX-License-Identifier: ISC

use twaudio::iq_adapter::IqMode;

use super::air::{FRAME, on_air};
use super::*;

fn read_while_keyed(
    samples: Vec<f32>,
    transmission: Range<usize>,
    muted: Option<Arc<AtomicBool>>,
) -> DemodulatorEnd {
    let (reader_end, demodulator_end) = demodulator_link(samples.len().div_ceil(CHUNK_SIZE));
    let shutdown = Arc::new(AtomicBool::new(false));
    let input = Keyed {
        recording: Recording { samples, shutdown: shutdown.clone() },
        position: 0,
        transmission,
        muted: muted.clone().unwrap_or_default(),
    };
    run_reader(
        "test-keyed",
        MONO,
        card(input),
        &mut SystemClock,
        &Mutex::new(ChannelTelemetry::new()),
        &AtomicBool::new(false),
        &broadcast::channel(16).0,
        &[reader_end],
        &shutdown,
        50.0,
        muted,
    )
    .unwrap();
    demodulator_end
}

#[test]
fn the_demodulators_get_silence_for_what_the_card_heard_while_the_radio_was_keyed() {
    let read = read_while_keyed(
        vec![0.25; 4 * CHUNK_SIZE],
        CHUNK_SIZE..3 * CHUNK_SIZE,
        Some(Arc::default()),
    );
    let received: Vec<f32> = read.audio.iter().flat_map(|chunk| chunk.samples.to_vec()).collect();
    let heard = vec![0.25; CHUNK_SIZE];
    assert_eq!(received, [heard.clone(), vec![0.0; 2 * CHUNK_SIZE], heard].concat());
}

fn frames_of_a_transmission_and_an_answer(muted: Option<Arc<AtomicBool>>) -> Vec<Vec<u8>> {
    let modulation = config::ModulationConfig::Afsk1200(vec![]);
    let frame = on_air(&modulation, IqMode::Direct);
    let transmission = 0..frame.len().next_multiple_of(CHUNK_SIZE);
    let mut samples = frame.clone();
    samples.resize(transmission.end + 48 * CHUNK_SIZE, 0.0);
    samples.extend(frame);
    samples.extend([0.0; CHUNK_SIZE]);

    let (frame_tx, mut frame_rx) = broadcast::channel(16);
    run_channel(
        &receiving(MONO, &[config::Framing::Hdlc]),
        &modulation,
        &read_while_keyed(samples, transmission, muted),
        frame_tx,
        &Arc::new(Mutex::new(ChannelTelemetry::new())),
    );
    std::iter::from_fn(|| frame_rx.try_recv().ok()).map(|frame| frame.payload.to_vec()).collect()
}

#[test]
fn a_half_duplex_channel_reports_the_answer_and_not_its_own_transmission() {
    let frames = frames_of_a_transmission_and_an_answer(Some(Arc::default()));
    assert_eq!(frames, [FRAME.to_vec()]);
}

#[test]
fn a_full_duplex_channel_reports_every_frame_it_hears() {
    let frames = frames_of_a_transmission_and_an_answer(None);
    assert_eq!(frames, [FRAME.to_vec(), FRAME.to_vec()]);
}
