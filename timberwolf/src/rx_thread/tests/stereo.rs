// SPDX-License-Identifier: ISC

use super::*;

const SR: f32 = 48000.0;

fn tone_between_silences() -> Vec<f32> {
    let mut samples = vec![0.0; (SR * 2.0) as usize];
    samples.extend(
        (0..(SR * 0.5) as usize)
            .map(|i| 0.5 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / SR).sin()),
    );
    samples.extend(vec![0.0; (SR * 0.5) as usize]);
    samples
}

fn interleaved(left: &[f32], right: &[f32]) -> Vec<f32> {
    left.iter().zip(right).flat_map(|(&l, &r)| [l, r]).collect()
}

fn read_stereo(samples: Vec<f32>) -> (Vec<bool>, Vec<f32>) {
    let shutdown = Arc::new(AtomicBool::new(false));
    let (dcd_tx, mut dcd_rx) = broadcast::channel::<modem_api::DcdEvent>(64);
    let (reader_end, demodulator_end) = demodulator_link(samples.len() / CHUNK_SIZE);
    run_reader(
        "test-stereo",
        StreamConfig { sample_rate: 48000, channels: Channels::Stereo },
        card(Recording { samples, shutdown: shutdown.clone() }),
        &mut SystemClock,
        &Mutex::new(ChannelTelemetry::new()),
        &AtomicBool::new(false),
        &dcd_tx,
        &[reader_end],
        &shutdown,
        50.0,
        None,
    )
    .unwrap();
    let mut edges = Vec::new();
    while let Ok(event) = dcd_rx.try_recv() {
        edges.push(event.carrier_detected);
    }
    let handed: Vec<f32> =
        demodulator_end.audio.iter().flat_map(|chunk| chunk.samples.to_vec()).collect();
    (edges, handed)
}

#[test]
fn a_stereo_reader_hears_carrier_on_the_first_channel() {
    let tone = tone_between_silences();
    let silence = vec![0.0; tone.len()];
    let (edges, _) = read_stereo(interleaved(&tone, &silence));
    assert_eq!(edges, vec![true, false]);
}

#[test]
fn a_stereo_reader_hears_no_carrier_on_the_second_channel() {
    let tone = tone_between_silences();
    let silence = vec![0.0; tone.len()];
    let (edges, _) = read_stereo(interleaved(&silence, &tone));
    assert_eq!(edges, Vec::<bool>::new());
}

#[test]
fn a_stereo_reader_hands_its_demodulator_both_channels_as_read() {
    let tone = tone_between_silences();
    let ramp: Vec<f32> = (0..tone.len()).map(|i| i as f32).collect();
    let samples = interleaved(&tone, &ramp);
    let (_, handed) = read_stereo(samples.clone());
    assert_eq!(handed, samples);
}
