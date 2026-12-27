// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

/// The clock that a channel's threads use to read the time and to sleep.
pub trait Clock: Send {
    fn now(&self) -> Instant;
    fn sleep(&mut self, duration: Duration);
}

/// The host's clock.
#[derive(Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
}
