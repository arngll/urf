// SPDX-License-Identifier: ISC

//! Every interleaving of a channel's reader with its demodulator
//! threads: the audio chunks it fans out to them, the shutdown that
//! stops it, and the telemetry they all write and the service reads.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

// Every thread the model checks runs on a thread of its own: loom 0.7
// interleaves the model's main thread with the others only after its
// first access, so a check made there misses interleavings.

/// A sound card that hands out one sample a read, numbered from 1,
/// and counts what it has handed out.
struct Device {
    samples: VecDeque<f32>,
    read: Arc<AtomicUsize>,
}

impl AudioInput for Device {
    fn read(&mut self, buf: &mut [f32]) -> usize {
        let Some(sample) = self.samples.pop_front() else {
            return 0;
        };
        buf[0] = sample;
        self.read.fetch_add(1, Ordering::Relaxed);
        1
    }
}

/// Loom's exploration with at most `PREEMPTIONS` preemptions a run:
/// the reader's idle loop leaves the full search unbounded.
fn bounded() -> loom::model::Builder {
    let mut builder = loom::model::Builder::new();
    builder.preemption_bound = Some(PREEMPTIONS);
    builder
}

const PREEMPTIONS: usize = 2;
const SAMPLES: usize = 1;
const DEMODULATORS: usize = 2;

/// Every chunk the reader takes from the sound card reaches every
/// demodulator, once and in order, wherever the shutdown falls.
#[test]
fn every_chunk_read_reaches_every_demodulator_once_in_order() {
    bounded().check(|| {
        let shutdown = Arc::new(AtomicBool::new(false));
        let read = Arc::new(AtomicUsize::new(0));
        let (outs, ins): (Vec<_>, Vec<_>) = (0..DEMODULATORS).map(|_| channel::bounded(1)).unzip();
        let demodulators: Vec<_> = ins
            .into_iter()
            .map(|audio_rx| {
                loom::thread::spawn(move || {
                    chunks(&audio_rx)
                        .map(|chunk| chunk.to_vec())
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let reader = {
            let device = Device {
                samples: (1..=SAMPLES).map(|n| n as f32).collect(),
                read: Arc::clone(&read),
            };
            let shutdown = Arc::clone(&shutdown);
            loom::thread::spawn(move || {
                run_reader(
                    "loom".into(),
                    48000,
                    Box::new(device),
                    Arc::new(Mutex::new(ChannelTelemetry::new())),
                    Arc::new(AtomicBool::new(false)),
                    broadcast::channel(1).0,
                    outs,
                    1,
                    shutdown,
                    50.0,
                    None,
                );
            })
        };
        loom::thread::spawn(move || shutdown.store(true, Ordering::Relaxed))
            .join()
            .expect("the shutdown");
        reader.join().expect("the reader");
        let sent: Vec<Vec<f32>> = (1..=read.load(Ordering::Relaxed))
            .map(|n| vec![n as f32])
            .collect();
        for demodulator in demodulators {
            assert_eq!(demodulator.join().expect("a demodulator"), sent);
        }
    });
}

fn decoded(telemetry: &ChannelTelemetry) -> u64 {
    telemetry
        .frame_counts
        .values()
        .map(|count| count.decoded)
        .sum()
}

/// Each demodulator records its batch of frames under one lock: the
/// service sees all of a batch or none of it, and no count is lost.
#[test]
fn a_batch_of_frames_is_counted_whole_and_never_lost() {
    loom::model(|| {
        let telemetry = Arc::new(Mutex::new(ChannelTelemetry::new()));
        let demodulator = |frames: usize| {
            let telemetry = Arc::clone(&telemetry);
            loom::thread::spawn(move || {
                let mut emitter =
                    FrameEmitter::new("loom".into(), broadcast::channel(1).0, telemetry);
                emitter.pending_frames.extend(std::iter::repeat_n(
                    (config::Framing::Hdlc, config::Modulation::Afsk1200, 0),
                    frames,
                ));
                emitter.flush_telemetry();
            })
        };
        let (two, three) = (demodulator(2), demodulator(3));
        let service = {
            let telemetry = Arc::clone(&telemetry);
            loom::thread::spawn(move || decoded(&telemetry.lock().expect("the telemetry")))
        };
        let seen = service.join().expect("the service");
        two.join().expect("a demodulator");
        three.join().expect("a demodulator");
        assert!(
            [0, 2, 3, 5].contains(&seen),
            "the service saw {seen} frames"
        );
        assert_eq!(decoded(&telemetry.lock().expect("the telemetry")), 5);
    });
}
