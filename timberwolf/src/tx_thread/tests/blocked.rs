// SPDX-License-Identifier: ISC

use std::sync::{Mutex, mpsc};

use super::*;
use crate::key_timer::{Expired, timed};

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

impl super::Clock for Clock {
    fn now(&self) -> Instant {
        self.start + self.elapsed()
    }

    fn sleep(&mut self, duration: Duration) {
        *self.elapsed.lock().unwrap() += duration;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    Raised,
    Lowered,
}

struct Radio {
    clock: Clock,
    calls: Arc<Mutex<Vec<(Line, Duration)>>>,
}

impl Ptt for Radio {
    fn key(&mut self) -> anyhow::Result<()> {
        self.calls.lock().unwrap().push((Line::Raised, self.clock.elapsed()));
        Ok(())
    }

    fn unkey(&mut self) -> anyhow::Result<()> {
        self.calls.lock().unwrap().push((Line::Lowered, self.clock.elapsed()));
        Ok(())
    }
}

struct Blocked {
    writing: mpsc::Sender<()>,
    released: mpsc::Receiver<()>,
}

impl AudioOutput for Blocked {
    fn write(&mut self, _: &[f32]) -> usize {
        let _ = self.writing.send(());
        let _ = self.released.recv();
        0
    }

    fn unplayed(&self) -> Duration {
        Duration::ZERO
    }
}

#[test]
fn a_tx_thread_that_blocks_in_a_write_is_unkeyed_at_six_seconds_and_cannot_key_again() {
    let clock = Clock::new();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let radio = Radio { clock: clock.clone(), calls: calls.clone() };
    let (ptt, timer) = timed("vhf", Box::new(radio), clock.clone());
    let (writing, is_writing) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let mut transmitter = on_a_clear_channel(Blocked { writing, released });
    transmitter.clock = Box::new(clock);
    transmitter.ptt = Box::new(ptt);
    let thread = std::thread::spawn(move || {
        [transmitter.play(&[0.0; 4], "vhf"), transmitter.play(&[0.0; 4], "vhf")]
    });
    is_writing.recv().unwrap();

    let Expired::Unkeyed(error) = timer.run() else {
        panic!("the line was not lowered");
    };
    assert_eq!(
        error.to_string(),
        "channel 'vhf': the radio was keyed for longer than 6s; the key timer unkeyed it"
    );
    let unkeyed_at = Duration::from_secs(6);
    assert_eq!(
        *calls.lock().unwrap(),
        [(Line::Raised, Duration::ZERO), (Line::Lowered, unkeyed_at)]
    );

    drop(release);
    assert_eq!(
        thread.join().unwrap(),
        [
            TxResult::Error(
                "transmission limit of 5s reached before the frame had played".to_owned()
            ),
            TxResult::Error("PTT key: the key timer has cut this channel off".to_owned()),
        ]
    );
    let raised = calls.lock().unwrap().iter().filter(|(line, _)| *line == Line::Raised).count();
    assert_eq!(raised, 1);
}
