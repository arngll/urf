// SPDX-License-Identifier: ISC

use std::sync::Mutex;

use twaudio::backend::{AudioInput, loopback_pair};

use super::*;
use crate::card::{AudioStreams, Card, Read};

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

struct Radio {
    clock: Clock,
    keyed_at: Duration,
    keyings: Arc<Mutex<Vec<Duration>>>,
}

impl crate::ptt::Ptt for Radio {
    fn key(&mut self) -> anyhow::Result<()> {
        self.keyed_at = self.clock.elapsed();
        Ok(())
    }

    fn unkey(&mut self) -> anyhow::Result<()> {
        self.keyings.lock().unwrap().push(self.clock.elapsed() - self.keyed_at);
        Ok(())
    }
}

fn keying(transmitter: &mut Transmitter, clock: &Clock) -> Arc<Mutex<Vec<Duration>>> {
    let keyings = Arc::new(Mutex::new(Vec::new()));
    transmitter.clock = Box::new(clock.clone());
    transmitter.ptt = Box::new(Radio {
        clock: clock.clone(),
        keyed_at: Duration::ZERO,
        keyings: keyings.clone(),
    });
    keyings
}

struct Hearing;

impl AudioInput for Hearing {
    fn read(&mut self, buf: &mut [f32]) -> usize {
        buf.len()
    }
}

struct Dead;

impl AudioOutput for Dead {
    fn write(&mut self, buf: &[f32]) -> usize {
        buf.len()
    }

    fn unplayed(&self) -> Duration {
        Duration::from_millis(100)
    }
}

#[test]
fn a_burst_on_a_card_that_stopped_playing_unkeys_after_a_second_and_the_card_is_reopened() {
    let clock = Clock::new();
    let (output, _input) = loopback_pair(16);
    let mut outputs = [Box::new(Dead) as Box<dyn AudioOutput>, Box::new(output)].into_iter();
    let mut card = Card::open("vhf", "hw:1,0", clock.start, move || {
        Ok(AudioStreams { output: outputs.next().unwrap(), input: Box::new(Hearing) })
    })
    .unwrap();
    let mut transmitter = on_a_clear_channel(Dead);
    transmitter.output = card.output();
    let keyings = keying(&mut transmitter, &clock);

    assert_eq!(
        transmitter.play(&[0.0; 4], "vhf"),
        TxResult::Error("the sound card has stopped playing".into())
    );
    assert_eq!(
        transmitter.play(&[0.0; 4], "vhf"),
        TxResult::Error("the sound card is not open".into())
    );
    assert_eq!(*keyings.lock().unwrap(), [Duration::from_secs(1)]);

    assert_eq!(card.read(&mut [0.0; 4], &clock).unwrap(), Read::Stalled);
    assert_eq!(card.read(&mut [0.0; 4], &clock).unwrap(), Read::Nothing);
    assert_eq!(transmitter.play(&[0.0; 4], "vhf"), TxResult::Accepted);
    assert_eq!(*keyings.lock().unwrap(), [Duration::from_secs(1), Duration::ZERO]);
    assert!(card.output().lock().as_ref().unwrap().has_played);
}

struct Crawling(Clock);

impl AudioOutput for Crawling {
    fn write(&mut self, buf: &[f32]) -> usize {
        buf.len()
    }

    fn unplayed(&self) -> Duration {
        Duration::from_secs(10).saturating_sub(self.0.elapsed() / 2)
    }
}

#[test]
fn a_burst_that_plays_too_slowly_is_cut_off_at_the_limit_and_its_card_stays_open() {
    let clock = Clock::new();
    let mut transmitter = on_a_clear_channel(Crawling(clock.clone()));
    let keyings = keying(&mut transmitter, &clock);
    assert_eq!(
        transmitter.play(&[0.0; 4], "vhf"),
        TxResult::Error("transmission limit of 5s reached before the frame had played".into())
    );
    assert_eq!(*keyings.lock().unwrap(), [Duration::from_secs(5)]);
    assert!(transmitter.output.is_open());
}
