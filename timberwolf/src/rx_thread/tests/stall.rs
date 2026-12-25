// SPDX-License-Identifier: ISC

use std::time::Instant;

use super::*;

const SECOND: usize = 48_000;
const HOLD_MS: f64 = 50.0;

#[derive(Clone)]
struct Clock {
    start: Instant,
    elapsed: Arc<Mutex<Duration>>,
}

impl Clock {
    fn new() -> Self {
        Self { start: Instant::now(), elapsed: Arc::default() }
    }

    fn elapsed(&self) -> Duration {
        *self.elapsed.lock().unwrap()
    }
}

impl crate::clock::Clock for Clock {
    fn now(&self) -> Instant {
        self.start + self.elapsed()
    }

    fn sleep(&mut self, duration: Duration) {
        *self.elapsed.lock().unwrap() += duration;
    }
}

struct Stopping(Vec<f32>);

impl AudioInput for Stopping {
    fn read(&mut self, buf: &mut [f32]) -> usize {
        let count = buf.len().min(self.0.len());
        for (to, from) in buf.iter_mut().zip(self.0.drain(..count)) {
            *to = from;
        }
        count
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Reopening {
    at: Duration,
    carrier_detected: bool,
}

struct Outcome {
    result: Result<()>,
    ended: Duration,
    reopenings: Vec<Reopening>,
    edges: Vec<bool>,
    carrier_detected: bool,
}

fn tone(samples: usize) -> Vec<f32> {
    (0..samples)
        .map(|i| 0.5 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / SECOND as f32).sin())
        .collect()
}

fn read_from_a_card_that_stops(
    before: Vec<f32>,
    failures: Option<usize>,
    after: Vec<f32>,
) -> Outcome {
    let mut clock = Clock::new();
    let shutdown = Arc::new(AtomicBool::new(false));
    let dcd_active = Arc::new(AtomicBool::new(false));
    let reopenings = Arc::new(Mutex::new(Vec::new()));
    let (dcd_tx, mut dcd_rx) = broadcast::channel::<modem_api::DcdEvent>(64);

    let mut first: Option<Box<dyn AudioInput>> = Some(Box::new(Stopping(before)));
    let mut returned: Option<Box<dyn AudioInput>> =
        Some(Box::new(Recording { samples: after, shutdown: shutdown.clone() }));
    let open = {
        let (clock, dcd_active) = (clock.clone(), dcd_active.clone());
        let reopenings = reopenings.clone();
        move || {
            let output = Box::new(twaudio::backend::loopback_pair(1).0);
            if let Some(input) = first.take() {
                return Ok(AudioStreams { output, input });
            }
            let mut reopenings = reopenings.lock().unwrap();
            reopenings.push(Reopening {
                at: clock.elapsed(),
                carrier_detected: dcd_active.load(Ordering::Relaxed),
            });
            if failures.is_none_or(|failures| reopenings.len() <= failures) {
                anyhow::bail!("the card is gone");
            }
            Ok(AudioStreams { output, input: returned.take().unwrap() })
        }
    };
    let card = Card::open("vhf", "hw:1,0", clock.start, open).unwrap();

    let result = run_reader(
        "vhf",
        MONO,
        card,
        &mut clock,
        &Mutex::new(ChannelTelemetry::new()),
        &dcd_active,
        &dcd_tx,
        &[],
        &shutdown,
        HOLD_MS,
        None,
    );
    let edges = std::iter::from_fn(|| dcd_rx.try_recv().ok());
    Outcome {
        result,
        ended: clock.elapsed(),
        edges: edges.map(|event| event.carrier_detected).collect(),
        reopenings: std::mem::take(&mut *reopenings.lock().unwrap()),
        carrier_detected: dcd_active.load(Ordering::Relaxed),
    }
}

fn busy_at(millis: u64) -> Reopening {
    Reopening { at: Duration::from_millis(millis), carrier_detected: true }
}

#[test]
fn a_clear_channel_reads_busy_from_the_stall_until_the_card_is_heard_again() {
    let outcome = read_from_a_card_that_stops(vec![0.0; SECOND], Some(2), vec![0.0; SECOND]);
    assert!(outcome.result.is_ok());
    assert_eq!(outcome.reopenings, [busy_at(1001), busy_at(3001), busy_at(5001)]);
    assert_eq!(outcome.edges, [false, true, false]);
    assert!(!outcome.carrier_detected);
}

#[test]
fn a_carrier_heard_when_the_card_stopped_is_released_once_the_card_hears_silence() {
    let before = [vec![0.0; SECOND], tone(SECOND / 2)].concat();
    let outcome = read_from_a_card_that_stops(before, Some(0), vec![0.0; SECOND]);
    assert!(outcome.result.is_ok());
    assert_eq!(outcome.reopenings, [busy_at(1001)]);
    assert_eq!(outcome.edges, [false, true, false]);
    assert!(!outcome.carrier_detected);
}

#[test]
fn a_carrier_heard_when_the_card_returns_keeps_the_channel_busy() {
    let outcome = read_from_a_card_that_stops(vec![0.0; SECOND], Some(0), tone(SECOND / 2));
    assert!(outcome.result.is_ok());
    assert_eq!(outcome.edges, [false, true]);
    assert!(outcome.carrier_detected);
}

#[test]
fn a_card_that_does_not_come_back_ends_the_reader_with_an_error_that_names_it() {
    let outcome = read_from_a_card_that_stops(vec![0.0; SECOND], None, Vec::new());
    assert_eq!(
        format!("{:#}", outcome.result.unwrap_err()),
        "channel 'vhf': sound card 'hw:1,0' has delivered no samples for 61 s: the card is gone"
    );
    assert_eq!(outcome.ended, Duration::from_millis(61_001));
    assert_eq!(outcome.reopenings.len(), 30);
    assert_eq!(outcome.edges, [false, true]);
    assert!(outcome.carrier_detected);
}
