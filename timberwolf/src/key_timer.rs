// SPDX-License-Identifier: ISC

use std::sync::{Arc, PoisonError, TryLockError};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};

use crate::clock::Clock;
use crate::ptt::Ptt;
use crate::sync::{Mutex, MutexGuard};
use crate::tx_thread::ANTI_HOGGING_LIMIT;

const KEY_LIMIT: Duration = ANTI_HOGGING_LIMIT.saturating_add(Duration::from_secs(1));

const POLL: Duration = Duration::from_millis(100);
const LINE_WAIT: Duration = Duration::from_millis(500);
const LINE_POLL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keying {
    Unkeyed,
    KeyedUntil(Instant),
    CutOff,
}

struct Line {
    ptt: Mutex<Box<dyn Ptt>>,
    keying: Mutex<Keying>,
}

impl Line {
    fn begin_keying(&self, until: Instant) -> Result<()> {
        let mut keying = lock(&self.keying);
        match *keying {
            Keying::Unkeyed => {
                *keying = Keying::KeyedUntil(until);
                Ok(())
            }
            Keying::KeyedUntil(_) => bail!("the radio has not unkeyed since its last transmission"),
            Keying::CutOff => bail!("the key timer has cut this channel off"),
        }
    }

    fn end_keying(&self) {
        let mut keying = lock(&self.keying);
        if *keying != Keying::CutOff {
            *keying = Keying::Unkeyed;
        }
    }

    fn cut_off_if_expired(&self, now: Instant) -> bool {
        let mut keying = lock(&self.keying);
        let expired = matches!(*keying, Keying::KeyedUntil(until) if now >= until);
        if expired {
            *keying = Keying::CutOff;
        }
        expired
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn try_lock<T>(mutex: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match mutex.try_lock() {
        Ok(guard) => Some(guard),
        Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

pub(crate) fn timed(
    channel_id: &str,
    ptt: Box<dyn Ptt>,
    clock: impl Clock + Clone + 'static,
) -> (TimedPtt, KeyTimer) {
    let line = Arc::new(Line { ptt: Mutex::new(ptt), keying: Mutex::new(Keying::Unkeyed) });
    let timed = TimedPtt { line: Arc::clone(&line), clock: Box::new(clock.clone()) };
    let timer = KeyTimer { channel_id: channel_id.to_owned(), line, clock: Box::new(clock) };
    (timed, timer)
}

pub(crate) struct TimedPtt {
    line: Arc<Line>,
    clock: Box<dyn Clock>,
}

impl Ptt for TimedPtt {
    fn key(&mut self) -> Result<()> {
        let mut ptt = lock(&self.line.ptt);
        self.line.begin_keying(self.clock.now() + KEY_LIMIT)?;
        ptt.key()
    }

    fn unkey(&mut self) -> Result<()> {
        lock(&self.line.ptt).unkey()?;
        self.line.end_keying();
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) enum Expired {
    Unkeyed(anyhow::Error),
    StillKeyed(anyhow::Error),
}

pub(crate) struct KeyTimer {
    channel_id: String,
    line: Arc<Line>,
    clock: Box<dyn Clock>,
}

impl KeyTimer {
    pub(crate) fn run(mut self) -> Expired {
        while !self.line.cut_off_if_expired(self.clock.now()) {
            self.clock.sleep(POLL);
        }
        self.unkey()
    }

    fn unkey(&mut self) -> Expired {
        let overrun = format!(
            "channel '{}': the radio was keyed for longer than {KEY_LIMIT:?}",
            self.channel_id
        );
        let give_up_at = self.clock.now() + LINE_WAIT;
        loop {
            if let Some(mut ptt) = try_lock(&self.line.ptt) {
                return match ptt.unkey() {
                    Ok(()) => Expired::Unkeyed(anyhow!("{overrun}; the key timer unkeyed it")),
                    Err(error) => Expired::StillKeyed(
                        error.context(format!("{overrun}, and the key timer could not unkey it")),
                    ),
                };
            }
            if self.clock.now() >= give_up_at {
                return Expired::StillKeyed(anyhow!(
                    "{overrun}, and a call to its PTT device has not returned"
                ));
            }
            self.clock.sleep(LINE_POLL);
        }
    }
}

#[cfg(all(test, timberwolf_loom))]
mod loom_models;

#[cfg(test)]
mod tests;
