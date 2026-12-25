// SPDX-License-Identifier: ISC

use super::*;

const HOLD_MS: f64 = 10.0;

fn silence(samples: usize) -> Vec<f32> {
    vec![0.0; samples]
}

fn tone(samples: usize) -> Vec<f32> {
    (0..samples)
        .map(|i| 0.5 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 48000.0).sin())
        .collect()
}

#[test]
fn a_carrier_that_drops_and_returns_within_one_chunk_is_reported_both_times() {
    let before = [silence(96_000), tone(23_424)].concat();
    let gap = 6_000;
    let released = before.len() + 5_849;
    let returned = before.len() + gap;
    assert_eq!(released / CHUNK_SIZE, returned / CHUNK_SIZE);

    let samples = [before, silence(gap), tone(24_000)].concat();
    let shutdown = Arc::new(AtomicBool::new(false));
    let dcd_active = AtomicBool::new(false);
    let (dcd_tx, mut dcd_rx) = broadcast::channel::<modem_api::DcdEvent>(64);
    run_reader(
        "test-edges",
        MONO,
        card(Recording { samples, shutdown: shutdown.clone() }),
        &mut SystemClock,
        &Mutex::new(ChannelTelemetry::new()),
        &dcd_active,
        &dcd_tx,
        &[],
        &shutdown,
        HOLD_MS,
        None,
    )
    .unwrap();
    let mut edges = Vec::new();
    while let Ok(event) = dcd_rx.try_recv() {
        edges.push(event.carrier_detected);
    }
    assert_eq!(edges, [false, true, false, true]);
    assert!(dcd_active.load(Ordering::Relaxed));
}
