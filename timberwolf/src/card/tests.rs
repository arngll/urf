// SPDX-License-Identifier: ISC

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use twaudio::backend::loopback_pair;

use super::*;
use crate::stall::STALL_LIMIT;

struct Clock(Instant);

impl crate::clock::Clock for Clock {
    fn now(&self) -> Instant {
        self.0
    }

    fn sleep(&mut self, duration: Duration) {
        self.0 += duration;
    }
}

struct Stream(Arc<AtomicUsize>);

impl Stream {
    fn open(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(count))
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl AudioInput for Stream {
    fn read(&mut self, _: &mut [f32]) -> usize {
        0
    }
}

impl AudioOutput for Stream {
    fn write(&mut self, buf: &[f32]) -> usize {
        buf.len()
    }

    fn unplayed(&self) -> Duration {
        Duration::ZERO
    }
}

fn reopen_after_a_stall(card: &mut Card, clock: &mut Clock) {
    clock.0 += STALL_LIMIT + Duration::from_millis(1);
    assert_eq!(card.read(&mut [0.0; 4], clock).unwrap(), Read::Stalled);
    assert_eq!(card.read(&mut [0.0; 4], clock).unwrap(), Read::Nothing);
}

#[test]
fn both_streams_of_a_card_are_closed_before_it_is_opened_again() {
    let streams = Arc::new(AtomicUsize::new(0));
    let found_open = Arc::new(Mutex::new(Vec::new()));
    let mut clock = Clock(Instant::now());
    let mut card = {
        let (streams, found_open) = (Arc::clone(&streams), Arc::clone(&found_open));
        Card::open("vhf", "hw:1,0", clock.0, move || {
            found_open.lock().unwrap().push(streams.load(Ordering::Relaxed));
            Ok(AudioStreams {
                output: Box::new(Stream::open(&streams)),
                input: Box::new(Stream::open(&streams)),
            })
        })
        .unwrap()
    };
    reopen_after_a_stall(&mut card, &mut clock);
    assert_eq!(*found_open.lock().unwrap(), [0, 0]);
    assert_eq!(streams.load(Ordering::Relaxed), 2);
}

#[test]
fn what_is_played_after_a_card_is_reopened_goes_to_the_new_output() {
    let (first, mut first_heard) = loopback_pair(16);
    let (second, mut second_heard) = loopback_pair(16);
    let mut outputs = [first, second].into_iter();
    let mut clock = Clock(Instant::now());
    let mut card = Card::open("vhf", "hw:1,0", clock.0, move || {
        let output = Box::new(outputs.next().unwrap());
        Ok(AudioStreams { output, input: Box::new(Stream::open(&Arc::default())) })
    })
    .unwrap();
    let output = card.output();
    reopen_after_a_stall(&mut card, &mut clock);

    assert_eq!(output.lock().as_mut().unwrap().stream.write(&[0.5; 4]), 4);
    let mut heard = [0.0; 16];
    assert_eq!(first_heard.read(&mut heard), 0);
    assert_eq!(second_heard.read(&mut heard), 4);
}

#[test]
fn the_output_of_a_card_that_cannot_be_opened_again_is_closed() {
    let mut streams = Some(());
    let mut clock = Clock(Instant::now());
    let mut card = Card::open("vhf", "hw:1,0", clock.0, move || {
        streams.take().ok_or_else(|| anyhow!("the card is gone"))?;
        let count = Arc::default();
        Ok(AudioStreams {
            output: Box::new(Stream::open(&count)),
            input: Box::new(Stream::open(&count)),
        })
    })
    .unwrap();
    let output = card.output();
    assert!(output.is_open());
    reopen_after_a_stall(&mut card, &mut clock);
    assert!(!output.is_open());
}

struct Hearing;

impl AudioInput for Hearing {
    fn read(&mut self, buf: &mut [f32]) -> usize {
        buf.len()
    }
}

fn that_hears_but_does_not_play() -> AudioStreams {
    let output = Box::new(Stream::open(&Arc::default()));
    AudioStreams { output, input: Box::new(Hearing) }
}

#[test]
fn a_card_whose_output_was_closed_is_opened_again_while_it_still_delivers_samples() {
    let mut clock = Clock(Instant::now());
    let mut card =
        Card::open("vhf", "hw:1,0", clock.0, || Ok(that_hears_but_does_not_play())).unwrap();
    let output = card.output();
    assert_eq!(card.read(&mut [0.0; 4], &clock).unwrap(), Read::Samples(4));
    output.close();
    clock.0 += Duration::from_millis(1);
    assert_eq!(card.read(&mut [0.0; 4], &clock).unwrap(), Read::Stalled);
    assert_eq!(card.read(&mut [0.0; 4], &clock).unwrap(), Read::Nothing);
    assert!(output.is_open());
    assert_eq!(card.read(&mut [0.0; 4], &clock).unwrap(), Read::Samples(4));
}

#[test]
fn a_card_whose_output_never_plays_is_given_up_with_an_error_that_names_it() {
    let mut clock = Clock(Instant::now());
    let mut card =
        Card::open("vhf", "hw:1,0", clock.0, || Ok(that_hears_but_does_not_play())).unwrap();
    let output = card.output();
    let mut reopenings = 0;
    let lost = loop {
        output.close();
        match card.read(&mut [0.0; 4], &clock) {
            Ok(Read::Nothing) => reopenings += 1,
            Ok(_) => {}
            Err(lost) => break lost,
        }
        clock.0 += Duration::from_millis(500);
    };
    assert_eq!(lost.to_string(), "channel 'vhf': sound card 'hw:1,0' has played nothing for 60 s");
    assert_eq!(reopenings, 30);
}

#[test]
fn a_card_whose_output_is_playing_a_burst_is_read_without_waiting_for_it() {
    let clock = Clock(Instant::now());
    let mut card =
        Card::open("vhf", "hw:1,0", clock.0, || Ok(that_hears_but_does_not_play())).unwrap();
    let output = card.output();
    let _playing = output.lock();
    assert_eq!(card.read(&mut [0.0; 4], &clock).unwrap(), Read::Samples(4));
}
