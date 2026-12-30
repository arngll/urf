// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Open,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub data: Bytes,
    pub writes: usize,
}

#[derive(Debug, Clone)]
struct Written {
    at: Instant,
    data: Bytes,
    writes: usize,
}

#[derive(Debug, Clone)]
pub struct Stream {
    hold_limit: Duration,
    queue: VecDeque<Written>,
    held: usize,
    flushed: usize,
    ended: bool,
    last_write: Option<Instant>,
    interval: Option<Duration>,
}

impl Stream {
    pub fn new(hold_limit: Duration) -> Self {
        Self {
            hold_limit,
            queue: VecDeque::new(),
            held: 0,
            flushed: 0,
            ended: false,
            last_write: None,
            interval: None,
        }
    }

    pub fn set_hold_limit(&mut self, hold_limit: Duration) {
        self.hold_limit = hold_limit;
    }

    pub fn write(&mut self, now: Instant, data: Bytes) {
        if let Some(last_write) = self.last_write.replace(now) {
            let interval = now - last_write;
            if interval <= self.hold_limit {
                self.interval = Some(match self.interval {
                    None => interval,
                    Some(smoothed) => (smoothed * 3 + interval) / 4,
                });
            }
        }
        self.held += data.len();
        self.queue.push_back(Written { at: now, data, writes: 1 });
    }

    pub fn flush(&mut self) {
        self.flushed = self.held;
    }

    pub fn end(&mut self) {
        self.ended = true;
    }

    pub fn cut(&mut self, now: Instant, size: NonZeroUsize, link: Link) -> Option<Frame> {
        if self.due_at(size, link)? > now {
            return None;
        }
        Some(self.take(self.held.min(size.get())))
    }

    pub fn due_at(&self, size: NonZeroUsize, link: Link) -> Option<Instant> {
        if link == Link::Closed {
            return None;
        }
        let oldest = self.queue.front()?.at;
        let newest = self.queue.back()?.at;
        if self.held >= size.get() || self.flushed > 0 || self.ended {
            return Some(oldest);
        }
        Some((newest + self.quiet_time()).min(oldest + self.hold_limit))
    }

    pub fn take_back(&mut self, now: Instant, frame: Frame) {
        self.held += frame.data.len();
        self.flushed += frame.data.len();
        self.queue.push_front(Written { at: now, data: frame.data, writes: frame.writes });
    }

    pub fn clear(&mut self) {
        self.queue.clear();
        self.held = 0;
        self.flushed = 0;
    }

    pub fn held(&self) -> usize {
        self.held
    }

    pub fn full_frames(&self, size: NonZeroUsize) -> usize {
        self.held / size
    }

    pub fn unsent(&self) -> usize {
        self.queue.iter().map(|written| written.writes).sum()
    }

    fn quiet_time(&self) -> Duration {
        self.interval.map_or(Duration::ZERO, |interval| (interval * 2).min(self.hold_limit))
    }

    fn take(&mut self, len: usize) -> Frame {
        let mut data = BytesMut::with_capacity(len);
        let mut writes = 0;
        while data.len() < len
            && let Some(oldest) = self.queue.front_mut()
        {
            let wanted = (len - data.len()).min(oldest.data.len());
            data.extend_from_slice(&oldest.data.split_to(wanted));
            if oldest.data.is_empty() {
                writes += oldest.writes;
                self.queue.pop_front();
            }
        }
        self.held -= data.len();
        self.flushed = self.flushed.saturating_sub(data.len());
        Frame { data: data.freeze(), writes }
    }
}

#[cfg(test)]
mod tests;
