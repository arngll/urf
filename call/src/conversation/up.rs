// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use bytes::Bytes;
use urf::port;

use crate::circuit::Counts;

const LEAST_AHEAD: u64 = 2048;
const SECONDS_AHEAD: u64 = 4;

#[derive(Debug)]
pub(crate) struct Up {
    pub(crate) port: port::Name,
    pub(crate) ending: bool,
    pub(crate) counts: Counts,
    since: Instant,
    counted: Instant,
    handed: u64,
    ahead: u64,
    ends_of_lines: VecDeque<u64>,
}

impl Up {
    pub(crate) fn new(port: port::Name, now: Instant) -> Self {
        Self {
            port,
            ending: false,
            counts: Counts::default(),
            since: now,
            counted: now,
            handed: 0,
            ahead: LEAST_AHEAD,
            ends_of_lines: VecDeque::new(),
        }
    }

    pub(crate) fn time(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.since)
    }

    pub(crate) fn hand(&mut self, octets: &Bytes) {
        self.handed += octets.len() as u64;
    }

    pub(crate) fn hand_line(&mut self, octets: &Bytes) {
        self.hand(octets);
        self.ends_of_lines.push_back(self.handed);
    }

    pub(crate) fn count(&mut self, counts: Counts, now: Instant) {
        let waited = now.saturating_duration_since(self.counted).as_secs().max(1);
        let in_a_second = counts.sent.saturating_sub(self.counts.sent) / waited;
        self.ahead = LEAST_AHEAD.max(SECONDS_AHEAD * in_a_second);
        self.counts = counts;
        self.counted = now;
        while self.ends_of_lines.front().is_some_and(|end| *end <= counts.sent) {
            self.ends_of_lines.pop_front();
        }
    }

    pub(crate) fn waiting_octets(&self) -> u64 {
        self.handed.saturating_sub(self.counts.sent)
    }

    pub(crate) fn waiting_lines(&self) -> usize {
        self.ends_of_lines.len()
    }

    pub(crate) fn has_room(&self) -> bool {
        !self.ending && self.waiting_octets() < self.ahead
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(sent: u64) -> Counts {
        Counts { sent, ..Counts::default() }
    }

    #[test]
    fn a_line_waits_until_its_last_octet_has_been_sent() {
        let now = Instant::now();
        let mut up = Up::new("vhf".parse().unwrap(), now);
        up.hand_line(&Bytes::from_static(b"lm\r"));
        up.hand_line(&Bytes::from_static(b"read 1182\r"));
        assert_eq!(up.waiting_lines(), 2);
        up.count(sent(3), now);
        assert_eq!(up.waiting_lines(), 1);
        up.count(sent(12), now);
        assert_eq!((up.waiting_lines(), up.waiting_octets()), (1, 1));
        up.count(sent(13), now);
        assert_eq!((up.waiting_lines(), up.waiting_octets()), (0, 0));
    }

    #[test]
    fn a_file_is_read_as_far_ahead_as_the_call_sends_in_four_seconds() {
        let mut now = Instant::now();
        let mut up = Up::new("vhf".parse().unwrap(), now);
        up.hand(&Bytes::from_static(&[0; 2047]));
        assert!(up.has_room());
        up.hand(&Bytes::from_static(&[0; 1]));
        assert!(!up.has_room());

        now += Duration::from_secs(2);
        up.count(sent(2048), now);
        up.hand(&Bytes::from_static(&[0; 4095]));
        assert!(up.has_room());
        up.hand(&Bytes::from_static(&[0; 1]));
        assert!(!up.has_room());
    }

    #[test]
    fn nothing_more_is_read_once_the_call_is_being_ended() {
        let mut up = Up::new("vhf".parse().unwrap(), Instant::now());
        up.ending = true;
        assert!(!up.has_room());
    }
}
