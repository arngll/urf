// SPDX-License-Identifier: ISC

use std::collections::VecDeque;

use urf::flexnet::codec::Ticks;
use urf::station;

const REMEMBERED_FOR: Ticks = Ticks(300);
const MOST_REMEMBERED: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Poll<P> {
    pub source: station::Id,
    pub destination: station::Id,
    pub port: P,
}

#[derive(Debug)]
struct Remembered<P> {
    poll: Poll<P>,
    sent_on: Ticks,
}

#[derive(Debug)]
pub struct Polls<P>(VecDeque<Remembered<P>>);

impl<P> Default for Polls<P> {
    fn default() -> Self {
        Self(VecDeque::new())
    }
}

impl<P: PartialEq> Polls<P> {
    pub fn remember(&mut self, now: Ticks, poll: Poll<P>) {
        self.forget_old(now);
        if self.0.len() < MOST_REMEMBERED {
            self.0.push_back(Remembered { poll, sent_on: now });
        }
    }

    pub fn take(&mut self, now: Ticks, poll: &Poll<P>) -> bool {
        self.forget_old(now);
        let at = self.0.iter().position(|remembered| remembered.poll == *poll);
        at.and_then(|at| self.0.remove(at)).is_some()
    }

    fn forget_old(&mut self, now: Ticks) {
        self.0.retain(|remembered| now - remembered.sent_on < REMEMBERED_FOR);
    }
}

#[cfg(test)]
mod tests;
