// SPDX-License-Identifier: ISC

use super::*;
use twmodem::channel::{Signal, Tx};

const FRAME: &[u8] =
    b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0A minute after the start.";
const MINUTE_NS: i64 = 60_000_000_000;

fn telemetry_a_minute_old() -> ChannelTelemetry {
    let minute = std::time::Duration::from_secs(60);
    let start = std::time::Instant::now().checked_sub(minute);
    ChannelTelemetry::since(start.expect("a clock that has run for a minute"))
}

fn assert_in_the_second_minute(timestamp_ns: i64) {
    assert!((MINUTE_NS..2 * MINUTE_NS).contains(&timestamp_ns), "{timestamp_ns} ns");
}

#[test]
fn a_frame_is_timed_from_the_start_of_the_daemon() {
    let modulation = config::ModulationConfig::Afsk1200(vec![]);
    let framing = config::Framing::Hdlc;
    let air = modulation.modem();
    let bits = twmodem::framing::burst(
        &twmodem::framing::preamble(framing, air, None),
        &[twmodem::framing::frame(FRAME, framing, config::FecLevelBit::Clear).unwrap()],
        &twmodem::framing::tail(framing, air, None),
    );
    let Signal::Real(samples) = Tx::new(air, 48000.0).burst(&bits, framing) else {
        panic!("AFSK is sent as real samples");
    };
    let (audio_tx, audio_rx) = channel::unbounded();
    for chunk in samples.chunks(CHUNK_SIZE) {
        audio_tx.send(Arc::from(chunk)).unwrap();
    }
    drop(audio_tx);
    let (frame_tx, mut frame_rx) = broadcast::channel(16);

    run_channel(
        &receiving(MONO, &[framing]),
        &modulation,
        &audio_rx,
        frame_tx,
        &Arc::new(Mutex::new(telemetry_a_minute_old())),
    );

    assert_in_the_second_minute(frame_rx.try_recv().unwrap().timestamp_ns);
}

#[test]
fn a_carrier_edge_is_timed_from_the_start_of_the_daemon() {
    let mut samples = vec![0.0; 96_000];
    samples.extend(
        (0..24_000).map(|i| 0.5 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 48000.0).sin()),
    );
    let shutdown = Arc::new(AtomicBool::new(false));
    let (dcd_tx, mut dcd_rx) = broadcast::channel::<modem_api::DcdEvent>(64);

    run_reader(
        "test-edge-time",
        MONO,
        card(Recording { samples, shutdown: shutdown.clone() }),
        &mut SystemClock,
        &Mutex::new(telemetry_a_minute_old()),
        &AtomicBool::new(false),
        &dcd_tx,
        &[],
        &shutdown,
        50.0,
        None,
    )
    .unwrap();

    assert_in_the_second_minute(dcd_rx.try_recv().unwrap().timestamp_ns);
}
