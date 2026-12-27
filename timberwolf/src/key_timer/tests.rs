// SPDX-License-Identifier: ISC

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;
use crate::clock::Clock as _;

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

#[derive(Clone, Default)]
struct Radio {
    keyed: Arc<AtomicBool>,
    refuses_to_key: bool,
    refuses_to_unkey: bool,
}

impl Radio {
    fn is_keyed(&self) -> bool {
        self.keyed.load(Ordering::Relaxed)
    }
}

impl Ptt for Radio {
    fn key(&mut self) -> Result<()> {
        self.keyed.store(true, Ordering::Relaxed);
        anyhow::ensure!(!self.refuses_to_key, "the relay is jammed");
        Ok(())
    }

    fn unkey(&mut self) -> Result<()> {
        anyhow::ensure!(!self.refuses_to_unkey, "the relay is stuck");
        self.keyed.store(false, Ordering::Relaxed);
        Ok(())
    }
}

fn unkeyed(expired: Expired) -> String {
    match expired {
        Expired::Unkeyed(error) => format!("{error:#}"),
        Expired::StillKeyed(error) => panic!("still keyed: {error:#}"),
    }
}

fn still_keyed(expired: Expired) -> String {
    match expired {
        Expired::StillKeyed(error) => format!("{error:#}"),
        Expired::Unkeyed(error) => panic!("unkeyed: {error:#}"),
    }
}

const UNKEYED: &str =
    "channel 'vhf': the radio was keyed for longer than 6s; the key timer unkeyed it";

#[test]
fn each_keying_has_six_seconds_of_its_own() {
    let mut clock = Clock::new();
    let radio = Radio::default();
    let (mut ptt, timer) = timed("vhf", Box::new(radio.clone()), clock.clone());
    ptt.key().unwrap();
    clock.sleep(Duration::from_secs(5));
    ptt.unkey().unwrap();
    ptt.key().unwrap();
    assert_eq!(unkeyed(timer.run()), UNKEYED);
    assert_eq!(clock.elapsed(), Duration::from_secs(11));
    assert!(!radio.is_keyed());
}

#[test]
fn a_radio_that_fails_to_key_is_timed_until_it_is_unkeyed() {
    let clock = Clock::new();
    let radio = Radio { refuses_to_key: true, ..Radio::default() };
    let (mut ptt, timer) = timed("vhf", Box::new(radio.clone()), clock.clone());
    assert_eq!(ptt.key().unwrap_err().to_string(), "the relay is jammed");
    assert_eq!(unkeyed(timer.run()), UNKEYED);
    assert_eq!(clock.elapsed(), Duration::from_secs(6));
    assert!(!radio.is_keyed());
}

#[test]
fn a_radio_that_fails_to_unkey_is_not_keyed_again_and_is_reported_still_keyed_at_the_limit() {
    let mut clock = Clock::new();
    let radio = Radio { refuses_to_unkey: true, ..Radio::default() };
    let (mut ptt, timer) = timed("vhf", Box::new(radio), clock.clone());
    ptt.key().unwrap();
    clock.sleep(Duration::from_secs(1));
    assert_eq!(ptt.unkey().unwrap_err().to_string(), "the relay is stuck");
    assert_eq!(
        ptt.key().unwrap_err().to_string(),
        "the radio has not unkeyed since its last transmission"
    );
    assert_eq!(
        still_keyed(timer.run()),
        "channel 'vhf': the radio was keyed for longer than 6s, and the key timer could not \
         unkey it: the relay is stuck"
    );
    assert_eq!(clock.elapsed(), Duration::from_secs(6));
}

#[test]
fn a_ptt_call_that_does_not_return_leaves_the_radio_still_keyed_after_half_a_second() {
    let clock = Clock::new();
    let radio = Radio::default();
    let (mut ptt, timer) = timed("vhf", Box::new(radio.clone()), clock.clone());
    ptt.key().unwrap();
    let line = Arc::clone(&timer.line);
    let _in_a_call = line.ptt.lock().unwrap();
    assert_eq!(
        still_keyed(timer.run()),
        "channel 'vhf': the radio was keyed for longer than 6s, and a call to its PTT device \
         has not returned"
    );
    assert_eq!(clock.elapsed(), Duration::from_millis(6500));
    assert!(radio.is_keyed());
}
