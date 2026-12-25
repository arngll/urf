// SPDX-License-Identifier: ISC

//! Loom models of a channel's reader thread and its demodulator threads.
//! They explore every interleaving of the audio chunks that the reader
//! sends to the demodulators, the shutdown that stops the reader, and the
//! telemetry that all of these threads write and the service reads.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use twaudio::backend::AudioInput;

use super::*;
use crate::card::AudioStreams;

// Every thread that a model checks is one that the model spawns.  Loom 0.7
// interleaves the model's main thread with the others only after the main
// thread's first access, so a check made there would miss interleavings.

/// A sound card that returns one sample per read, numbered from 1, and
/// counts the samples it has returned.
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

struct Clock(Instant);

impl super::Clock for Clock {
    fn now(&self) -> Instant {
        self.0
    }

    fn sleep(&mut self, _: Duration) {
        loom::thread::yield_now();
    }
}

/// Returns a loom model that explores at most `PREEMPTIONS` preemptions per
/// run.  The reader's idle loop makes a full search unbounded.
fn bounded() -> loom::model::Builder {
    let mut builder = loom::model::Builder::new();
    builder.preemption_bound = Some(PREEMPTIONS);
    builder
}

const PREEMPTIONS: usize = 2;
const SAMPLES: usize = 1;
const DEMODULATORS: usize = 2;

fn demodulator(audio_rx: channel::Receiver<Arc<[f32]>>) -> loom::thread::JoinHandle<Vec<Vec<f32>>> {
    loom::thread::spawn(move || chunks(&audio_rx).map(|chunk| chunk.to_vec()).collect::<Vec<_>>())
}

fn spawn_reader(
    read: Arc<AtomicUsize>,
    shutdown: Arc<AtomicBool>,
    outs: Vec<channel::Sender<Arc<[f32]>>>,
) -> loom::thread::JoinHandle<()> {
    let device = Device { samples: (1..=SAMPLES).map(|n| n as f32).collect(), read };
    let mut clock = Clock(Instant::now());
    let mut streams = Some(AudioStreams {
        output: Box::new(twaudio::backend::loopback_pair(1).0),
        input: Box::new(device),
    });
    loom::thread::spawn(move || {
        let card = Card::open("loom", "loom", clock.0, move || {
            Ok(streams.take().expect("the card is opened once"))
        })
        .expect("the card");
        run_reader(
            "loom",
            StreamConfig { sample_rate: 48000, channels: Channels::Mono },
            card,
            &mut clock,
            &Mutex::new(ChannelTelemetry::new()),
            &AtomicBool::new(false),
            &broadcast::channel(1).0,
            &outs,
            &shutdown,
            50.0,
            None,
        )
        .expect("the reader");
    })
}

/// Every chunk that the reader reads from the sound card reaches every
/// demodulator once and in order, regardless of when the shutdown happens.
#[test]
fn every_chunk_read_reaches_every_demodulator_once_in_order() {
    bounded().check(|| {
        let shutdown = Arc::new(AtomicBool::new(false));
        let read = Arc::new(AtomicUsize::new(0));
        let (outs, ins): (Vec<_>, Vec<_>) = (0..DEMODULATORS).map(|_| channel::bounded(1)).unzip();
        let demodulators: Vec<_> = ins.into_iter().map(demodulator).collect();
        let reader = spawn_reader(Arc::clone(&read), Arc::clone(&shutdown), outs);
        loom::thread::spawn(move || shutdown.store(true, Ordering::Relaxed))
            .join()
            .expect("the shutdown");
        reader.join().expect("the reader");
        let sent: Vec<Vec<f32>> =
            (1..=read.load(Ordering::Relaxed)).map(|n| vec![n as f32]).collect();
        for demodulator in demodulators {
            assert_eq!(demodulator.join().expect("a demodulator"), sent);
        }
    });
}

fn decoded(telemetry: &ChannelTelemetry) -> u64 {
    telemetry.frame_counts.values().map(|count| count.decoded).sum()
}

/// Each demodulator records a batch of frames while holding the lock once,
/// so the service sees either all of a batch or none of it, and no count is
/// lost.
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
        assert!([0, 2, 3, 5].contains(&seen), "the service saw {seen} frames");
        assert_eq!(decoded(&telemetry.lock().expect("the telemetry")), 5);
    });
}
