// SPDX-License-Identifier: ISC

use super::*;
use crate::stop::{RECEIVERS_LIMIT, join_within};

struct Silent;

impl AudioInput for Silent {
    fn read(&mut self, _: &mut [f32]) -> usize {
        0
    }
}

struct Late {
    empty_reads: usize,
    recording: Recording,
}

impl AudioInput for Late {
    fn read(&mut self, buf: &mut [f32]) -> usize {
        if self.empty_reads > 0 {
            self.empty_reads -= 1;
            return 0;
        }
        self.recording.read(buf)
    }
}

fn read_until_shutdown(input: impl AudioInput, shutdown: &AtomicBool, demodulators: &[ReaderEnd]) {
    run_reader(
        "silence-test",
        MONO,
        card(input),
        &mut SystemClock,
        &Mutex::new(ChannelTelemetry::new()),
        &AtomicBool::new(false),
        &broadcast::channel(1).0,
        demodulators,
        shutdown,
        50.0,
        None,
    )
    .unwrap();
}

#[test]
fn a_reader_whose_card_delivers_nothing_stops_when_asked() {
    let shutdown = Arc::new(AtomicBool::new(false));
    let asked = shutdown.clone();
    let reader = std::thread::spawn(move || read_until_shutdown(Silent, &shutdown, &[]));
    asked.store(true, Ordering::Relaxed);
    assert_eq!(join_within(vec![reader], RECEIVERS_LIMIT), Vec::<String>::new());
}

#[test]
fn a_reader_loses_nothing_from_a_card_that_delivers_late() {
    let samples: Vec<f32> = (0..CHUNK_SIZE + 100).map(|n| n as f32 / 2048.0).collect();
    let shutdown = Arc::new(AtomicBool::new(false));
    let recording = Recording { samples: samples.clone(), shutdown: shutdown.clone() };
    let (reader_end, demodulator_end) = demodulator_link(2);
    read_until_shutdown(Late { empty_reads: 20, recording }, &shutdown, &[reader_end]);
    let received: Vec<f32> =
        demodulator_end.audio.iter().flat_map(|chunk| chunk.samples.to_vec()).collect();
    assert_eq!(received, samples);
}
