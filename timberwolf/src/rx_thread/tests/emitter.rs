// SPDX-License-Identifier: ISC

use super::*;
use twmodem::channel::receive::Event;

fn decoded(payload: &'static [u8]) -> Event {
    Event::Decoded {
        framing: config::Framing::Fx25,
        payload: Bytes::from_static(payload),
        corrections: 3,
    }
}

#[test]
fn telemetry_counts_a_frame_once_however_many_paths_decode_it() {
    let telemetry = Arc::new(Mutex::new(ChannelTelemetry::new()));
    let (frame_tx, _frame_rx) = broadcast::channel(16);
    let mut emitter = FrameEmitter::new("test".to_owned(), frame_tx, telemetry.clone());
    let heard = Heard {
        modulation: config::Modulation::Afsk1200,
        sig_rms: 1.0,
        noise_rms: 0.1,
        timestamp_ns: 1,
    };
    let first_chunk = vec![decoded(b"first"), decoded(b"first"), decoded(b"second")];
    emit_events(first_chunk, heard, "test", &mut emitter);
    emit_events(vec![decoded(b"second")], heard, "test", &mut emitter);

    let telemetry = telemetry.lock().unwrap();
    let key = crate::telemetry::FrameKey {
        framing: config::Framing::Fx25,
        modulation: config::Modulation::Afsk1200,
    };
    assert_eq!(telemetry.frame_counts[&key].decoded, 2);
    assert_eq!(telemetry.rs_corrections_total, 6);
    assert_eq!(telemetry.inter_frame_window(), 1);
}
