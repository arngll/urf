// SPDX-License-Identifier: ISC

use super::*;
use twmodem::channel::receive::Event;

fn decoded(payload: &'static [u8]) -> Event {
    decoded_with(config::Framing::Fx25, payload, Some(3))
}

fn decoded_with(
    framing: config::Framing,
    payload: &'static [u8],
    corrections: Option<usize>,
) -> Event {
    Event::Decoded { framing, payload: Bytes::from_static(payload), corrections, samples: 0..1 }
}

const HEARD: Heard = Heard {
    modulation: config::Modulation::Afsk1200,
    sig_rms: 1.0,
    noise_rms: 0.1,
    timestamp_ns: 1,
};

#[test]
fn a_frame_heard_twice_is_forwarded_and_counted_twice() {
    let telemetry = Arc::new(Mutex::new(ChannelTelemetry::new()));
    let (frame_tx, mut frame_rx) = broadcast::channel(16);
    let mut emitter = FrameEmitter::new("test".to_owned(), frame_tx, telemetry.clone());
    emit_events(vec![decoded(b"first"), decoded(b"second")], HEARD, "test", &mut emitter);
    emit_events(vec![decoded(b"first")], HEARD, "test", &mut emitter);

    let forwarded: Vec<Bytes> =
        std::iter::from_fn(|| frame_rx.try_recv().ok()).map(|frame| frame.payload).collect();
    assert_eq!(forwarded, [&b"first"[..], b"second", b"first"]);

    let telemetry = telemetry.lock().unwrap();
    let key = crate::telemetry::FrameKey {
        framing: config::Framing::Fx25,
        modulation: config::Modulation::Afsk1200,
    };
    assert_eq!(telemetry.frame_counts[&key].decoded, 3);
    assert_eq!(telemetry.rs_corrections_total, 9);
    assert_eq!(telemetry.inter_frame_window(), 2);
}

#[test]
fn a_frame_says_how_many_symbols_were_corrected_only_if_its_framing_corrects_errors() {
    let (frame_tx, mut frame_rx) = broadcast::channel(16);
    let telemetry = Arc::new(Mutex::new(ChannelTelemetry::new()));
    let mut emitter = FrameEmitter::new("test".to_owned(), frame_tx, telemetry);
    let events = vec![
        decoded_with(config::Framing::Hdlc, b"hdlc", None),
        decoded_with(config::Framing::Fx25, b"clean", Some(0)),
        decoded_with(config::Framing::Fx25, b"noisy", Some(3)),
    ];
    emit_events(events, HEARD, "test", &mut emitter);

    let mut corrections = || frame_rx.try_recv().unwrap().signal.unwrap().rs_corrections;
    assert_eq!(corrections(), None);
    assert_eq!(corrections(), Some(0));
    assert_eq!(corrections(), Some(3));
}

#[test]
fn frames_that_two_receivers_of_a_channel_report_together_are_a_collision() {
    let telemetry = Arc::new(Mutex::new(ChannelTelemetry::new()));
    let (frame_tx, _frame_rx) = broadcast::channel(16);
    let emitter = || FrameEmitter::new("test".to_owned(), frame_tx.clone(), telemetry.clone());
    let (mut afsk, mut g3ruh) = (emitter(), emitter());
    let heard_at = |modulation, timestamp_ns| Heard { modulation, timestamp_ns, ..HEARD };
    emit_events(
        vec![decoded(b"first")],
        heard_at(config::Modulation::Afsk1200, 1_000_000_000),
        "test",
        &mut afsk,
    );
    emit_events(
        vec![decoded(b"second")],
        heard_at(config::Modulation::G3ruh9600, 1_010_000_000),
        "test",
        &mut g3ruh,
    );
    assert_eq!(telemetry.lock().unwrap().collisions, 1);
}
