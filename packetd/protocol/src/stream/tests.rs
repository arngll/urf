// SPDX-License-Identifier: ISC

use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

use bytes::Bytes;
use proptest::prelude::*;

use super::{Frame, Link, Stream};

const TICK: Duration = Duration::from_millis(1);

const fn ticks(n: u32) -> Duration {
    Duration::from_millis(n as u64)
}

fn size(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).unwrap()
}

fn frame(data: &'static str, writes: usize) -> Frame {
    Frame { data: Bytes::from_static(data.as_bytes()), writes }
}

fn text(data: &'static str) -> Bytes {
    Bytes::from_static(data.as_bytes())
}

fn stream_with_interval(start: Instant, interval: Duration, hold_limit: Duration) -> Stream {
    let mut stream = Stream::new(hold_limit);
    stream.write(start, text("a"));
    stream.write(start + interval, text("b"));
    stream.flush();
    assert_eq!(stream.cut(start + interval, size(8), Link::Open), Some(frame("ab", 2)));
    stream
}

#[test]
fn a_cleared_stream_holds_nothing_and_forgets_its_flush() {
    let start = Instant::now();
    let mut stream = Stream::new(ticks(100));
    stream.write(start, text("a"));
    stream.flush();
    stream.clear();
    assert_eq!((stream.held(), stream.unsent()), (0, 0));
    assert_eq!(stream.due_at(size(8), Link::Open), None);
    stream.write(start + ticks(10), text("b"));
    assert_eq!(stream.due_at(size(8), Link::Open), Some(start + ticks(30)));
}

#[test]
fn a_first_short_write_goes_at_once() {
    let now = Instant::now();
    let mut stream = Stream::new(ticks(100));
    stream.write(now, text("=> "));
    assert_eq!(stream.due_at(size(8), Link::Open), Some(now));
    assert_eq!(stream.cut(now, size(8), Link::Open), Some(frame("=> ", 1)));
    assert_eq!(stream.cut(now, size(8), Link::Open), None);
}

#[test]
fn writes_are_joined_and_cut_at_exactly_the_size() {
    let now = Instant::now();
    let mut stream = Stream::new(ticks(100));
    stream.write(now, text("one "));
    stream.write(now + ticks(1), text("two "));
    stream.write(now + ticks(2), text("three"));
    let now = now + ticks(2);
    assert_eq!(stream.cut(now, size(6), Link::Open), Some(frame("one tw", 1)));
    assert_eq!(stream.cut(now, size(6), Link::Open), Some(frame("o thre", 1)));
    assert_eq!(stream.cut(now, size(6), Link::Open), None);
    assert_eq!(stream.held(), 1);
}

#[test]
fn a_write_longer_than_the_size_ends_in_the_frame_that_has_its_last_octet() {
    let now = Instant::now();
    let mut stream = Stream::new(ticks(100));
    stream.write(now, text("abcdefg"));
    assert_eq!(stream.cut(now, size(3), Link::Open), Some(frame("abc", 0)));
    assert_eq!(stream.cut(now, size(3), Link::Open), Some(frame("def", 0)));
    assert_eq!(stream.cut(now, size(3), Link::Open), Some(frame("g", 1)));
}

#[test]
fn a_remainder_waits_twice_the_interval_between_writes() {
    let start = Instant::now();
    let mut stream = stream_with_interval(start, ticks(4), ticks(100));
    let now = start + ticks(8);
    stream.write(now, text("c"));
    assert_eq!(stream.due_at(size(8), Link::Open), Some(now + ticks(8)));
    assert_eq!(stream.cut(now + ticks(7), size(8), Link::Open), None);
    assert_eq!(stream.cut(now + ticks(8), size(8), Link::Open), Some(frame("c", 1)));
}

#[test]
fn the_newest_interval_counts_for_a_quarter() {
    let start = Instant::now();
    let mut stream = stream_with_interval(start, ticks(4), ticks(100));
    let now = start + ticks(4) + ticks(12);
    stream.write(now, text("c"));
    assert_eq!(stream.due_at(size(8), Link::Open), Some(now + ticks(12)));
}

#[test]
fn the_quiet_time_is_never_more_than_the_hold_limit() {
    let start = Instant::now();
    let mut stream = stream_with_interval(start, ticks(80), ticks(100));
    let now = start + ticks(160);
    stream.write(now, text("c"));
    assert_eq!(stream.due_at(size(8), Link::Open), Some(now + ticks(100)));
}

#[test]
fn an_interval_longer_than_the_hold_limit_is_a_pause_and_not_a_sample() {
    let start = Instant::now();
    let mut stream = Stream::new(ticks(100));
    for write in 0..3 {
        let now = start + ticks(101) * write;
        stream.write(now, text("line"));
        assert_eq!(stream.cut(now, size(8), Link::Open), Some(frame("line", 1)));
    }
}

#[test]
fn a_pause_leaves_the_quiet_time_as_it_was() {
    let start = Instant::now();
    let mut stream = stream_with_interval(start, ticks(4), ticks(100));
    let now = start + ticks(1000);
    stream.write(now, text("c"));
    assert_eq!(stream.due_at(size(8), Link::Open), Some(now + ticks(8)));
}

#[test]
fn a_flush_is_not_a_sample() {
    let start = Instant::now();
    let mut stream = stream_with_interval(start, ticks(4), ticks(100));
    stream.flush();
    let now = start + ticks(8);
    stream.write(now, text("c"));
    assert_eq!(stream.due_at(size(8), Link::Open), Some(now + ticks(8)));
}

#[test]
fn a_flush_with_nothing_unsent_sends_no_frame_and_later_octets_wait_as_before() {
    let start = Instant::now();
    let mut stream = stream_with_interval(start, ticks(4), ticks(100));
    let now = start + ticks(8);
    stream.flush();
    assert_eq!(stream.cut(now, size(8), Link::Open), None);
    stream.write(now, text("c"));
    assert_eq!(stream.cut(now, size(8), Link::Open), None);
}

#[test]
fn octets_written_after_a_flush_share_its_frame_and_then_wait_by_the_ordinary_rule() {
    let start = Instant::now();
    let mut stream = stream_with_interval(start, ticks(4), ticks(100));
    let now = start + ticks(8);
    stream.write(now, text("abcde"));
    stream.flush();
    stream.write(now, text("fgh"));
    assert_eq!(stream.cut(now, size(6), Link::Open), Some(frame("abcdef", 1)));
    assert_eq!(stream.cut(now, size(6), Link::Open), None);
}

#[test]
fn an_ended_stream_sends_its_remainder_at_once() {
    let start = Instant::now();
    let mut stream = stream_with_interval(start, ticks(4), ticks(100));
    let now = start + ticks(8);
    stream.write(now, text("bye"));
    assert_eq!(stream.cut(now, size(8), Link::Open), None);
    stream.end();
    assert_eq!(stream.cut(now, size(8), Link::Open), Some(frame("bye", 1)));
}

#[test]
fn a_frame_taken_back_goes_again_ahead_of_the_rest() {
    let start = Instant::now();
    let mut stream = stream_with_interval(start, ticks(4), ticks(100));
    let now = start + ticks(8);
    stream.write(now, text("abcd"));
    let lost = stream.cut(now, size(3), Link::Open).unwrap();
    assert_eq!(lost, Frame { data: text("abc"), writes: 0 });
    stream.take_back(now, lost);
    assert_eq!(stream.held(), 4);
    assert_eq!(stream.cut(now, size(8), Link::Open), Some(frame("abcd", 1)));
}

#[test]
fn a_frame_taken_back_does_not_wait() {
    let start = Instant::now();
    let mut stream = stream_with_interval(start, ticks(4), ticks(100));
    let now = start + ticks(8);
    stream.write(now, text("abc"));
    let lost = stream.cut(now, size(3), Link::Open).unwrap();
    stream.take_back(now, lost);
    assert_eq!(stream.cut(now, size(8), Link::Open), Some(frame("abc", 1)));
}

#[test]
fn unsent_counts_writes_until_their_last_octet_is_cut() {
    let now = Instant::now();
    let mut stream = Stream::new(ticks(100));
    stream.write(now, text("abc"));
    stream.write(now, text("def"));
    assert_eq!((stream.unsent(), stream.full_frames(size(2))), (2, 3));
    assert_eq!(stream.cut(now, size(4), Link::Open), Some(frame("abcd", 1)));
    assert_eq!((stream.unsent(), stream.full_frames(size(4))), (1, 0));
}

#[test]
fn no_wait_would_send_a_burst_in_a_frame_for_each_write() {
    let start = Instant::now();
    let mut stream = stream_with_interval(start, ticks(4), ticks(100));
    let now = start + ticks(8);
    stream.write(now, text("c"));
    assert_eq!(stream.cut(now, size(8), Link::Open), None);
    stream.write(now + ticks(4), text("d"));
    assert_eq!(stream.cut(now + ticks(4), size(8), Link::Open), None);
    assert_eq!(stream.cut(now + ticks(12), size(8), Link::Open), Some(frame("cd", 2)));
}

#[test]
fn no_hold_limit_would_keep_a_remainder_for_as_long_as_a_little_is_written() {
    let start = Instant::now();
    let mut stream = stream_with_interval(start, ticks(4), ticks(10));
    let first = start + ticks(8);
    for write in 0..3 {
        let now = first + ticks(4) * write;
        stream.write(now, text("."));
        assert_eq!(stream.cut(now, size(80), Link::Open), None);
    }
    assert_eq!(stream.due_at(size(80), Link::Open), Some(first + ticks(10)));
    assert_eq!(stream.cut(first + ticks(10), size(80), Link::Open), Some(frame("...", 3)));
}

#[test]
fn flush_ignored_would_hold_a_flushed_remainder_for_the_quiet_time() {
    let start = Instant::now();
    let mut stream = stream_with_interval(start, ticks(4), ticks(100));
    let now = start + ticks(8);
    stream.write(now, text("=> "));
    assert_eq!(stream.cut(now, size(8), Link::Open), None);
    stream.flush();
    assert_eq!(stream.due_at(size(8), Link::Open), Some(now));
    assert_eq!(stream.cut(now, size(8), Link::Open), Some(frame("=> ", 1)));
}

#[test]
fn while_closed_would_cut_a_frame_the_link_cannot_send() {
    let now = Instant::now();
    let mut stream = Stream::new(ticks(10));
    stream.write(now, text("abcdefghij"));
    stream.flush();
    stream.end();
    let later = now + ticks(1000);
    assert_eq!(stream.due_at(size(4), Link::Closed), None);
    assert_eq!(stream.cut(later, size(4), Link::Closed), None);
    assert_eq!(stream.cut(later, size(4), Link::Open), Some(frame("abcd", 0)));
}

const OCTETS: usize = 40;
const MOST_WRITTEN: usize = 3;
const FLOOR: usize = 2;
const CEILING: usize = 4;
const HOLD_LIMIT: u32 = 6;

#[derive(Debug, Clone, Copy)]
enum Action {
    Write(usize),
    Flush,
    End,
    Resize(usize),
    Open,
    Close,
    Cut,
    Tick,
}

fn action() -> impl Strategy<Value = Action> {
    prop_oneof![
        6 => (1..=MOST_WRITTEN).prop_map(Action::Write),
        1 => Just(Action::Flush),
        1 => Just(Action::Resize(FLOOR)),
        1 => (FLOOR..=CEILING).prop_map(Action::Resize),
        2 => Just(Action::Open),
        1 => Just(Action::Close),
        4 => Just(Action::Cut),
        8 => Just(Action::Tick),
    ]
}

fn actions() -> impl Strategy<Value = Vec<Action>> {
    (prop::collection::vec(action(), 0..120), any::<prop::sample::Index>(), any::<bool>()).prop_map(
        |(mut actions, at, ends)| {
            if ends {
                actions.insert(at.index(actions.len() + 1), Action::End);
            }
            actions
        },
    )
}

#[derive(Debug, Clone, Copy)]
struct Octet {
    id: usize,
    age: u32,
    ready: u32,
}

struct Model {
    stream: Stream,
    now: Instant,
    written: usize,
    queue: Vec<Octet>,
    air: Vec<usize>,
    size: usize,
    last_write: Option<Instant>,
    interval: Option<Duration>,
    flushed: usize,
    ended: bool,
    link: Link,
}

impl Model {
    fn new() -> Self {
        Self {
            stream: Stream::new(ticks(HOLD_LIMIT)),
            now: Instant::now(),
            written: 0,
            queue: Vec::new(),
            air: Vec::new(),
            size: CEILING,
            last_write: None,
            interval: None,
            flushed: 0,
            ended: false,
            link: Link::Closed,
        }
    }

    fn quiet(&self) -> Duration {
        self.interval.map_or(Duration::ZERO, |interval| (interval * 2).min(ticks(HOLD_LIMIT)))
    }

    fn due(&self) -> bool {
        self.ended
            || self.queue.first().is_some_and(|oldest| oldest.id <= self.flushed)
            || self.queue.first().is_some_and(|oldest| oldest.age >= HOLD_LIMIT)
            || self.last_write.is_none_or(|at| self.now - at >= self.quiet())
    }

    fn can_cut(&self) -> bool {
        self.link == Link::Open
            && !self.queue.is_empty()
            && (self.queue.len() >= self.size || self.due())
    }

    fn write(&mut self, octets: usize) {
        if self.ended || self.written + octets > OCTETS {
            return;
        }
        let ids = self.written + 1..=self.written + octets;
        let data: Vec<u8> = ids.clone().map(|id| u8::try_from(id).unwrap()).collect();
        self.stream.write(self.now, data.into());
        self.queue.extend(ids.map(|id| Octet { id, age: 0, ready: 0 }));
        self.written += octets;
        if let Some(sample) = self.last_write.map(|at| self.now - at)
            && sample <= ticks(HOLD_LIMIT)
        {
            self.interval = Some(match self.interval {
                None => sample,
                Some(interval) => (interval * 3 + sample) / 4,
            });
        }
        self.last_write = Some(self.now);
    }

    fn cut(&mut self) -> Result<(), TestCaseError> {
        let can_cut = self.can_cut();
        let frame = self.stream.cut(self.now, size(self.size), self.link);
        prop_assert_eq!(frame.is_some(), can_cut);
        let Some(Frame { data, .. }) = frame else {
            return Ok(());
        };
        prop_assert_eq!(self.link, Link::Open, "OnlyWhenOpen");
        prop_assert!(data.len() <= self.size, "WithinSize");
        if data.len() < self.size {
            prop_assert!(self.due() && data.len() == self.queue.len(), "ShortOnlyWhenDue");
        }
        self.queue.drain(..data.len());
        self.air.extend(data.iter().map(|&id| usize::from(id)));
        Ok(())
    }

    fn tick(&mut self) {
        if self.can_cut() {
            return;
        }
        self.now += TICK;
        for octet in &mut self.queue {
            octet.age += 1;
            octet.ready += u32::from(self.link == Link::Open);
        }
    }

    fn step(&mut self, action: Action) -> Result<(), TestCaseError> {
        match action {
            Action::Write(octets) => self.write(octets),
            Action::Flush if !self.ended => {
                self.stream.flush();
                self.flushed = self.written;
            }
            Action::Flush => {}
            Action::End => {
                self.stream.end();
                self.ended = true;
            }
            Action::Resize(size) => self.size = size,
            Action::Open => self.link = Link::Open,
            Action::Close => self.link = Link::Closed,
            Action::Cut => self.cut()?,
            Action::Tick => {
                let flush_waits = self.link == Link::Open
                    && self.queue.first().is_some_and(|oldest| oldest.id <= self.flushed);
                let before = self.now;
                self.tick();
                prop_assert!(!flush_waits || self.now == before, "FlushWaitsForNothing");
            }
        }
        self.holds()
    }

    fn holds(&self) -> Result<(), TestCaseError> {
        let sent_and_held: Vec<usize> =
            self.air.iter().copied().chain(self.queue.iter().map(|octet| octet.id)).collect();
        let written: Vec<usize> = (1..=self.written).collect();
        prop_assert_eq!(sent_and_held, written, "InOrder");
        prop_assert_eq!(self.stream.held(), self.queue.len());
        prop_assert!(self.queue.iter().all(|octet| octet.ready <= HOLD_LIMIT), "WaitIsBounded");
        let due_at = self.stream.due_at(size(self.size), self.link);
        prop_assert_eq!(due_at.is_some_and(|at| at <= self.now), self.can_cut());
        Ok(())
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn a_stream_steps_as_the_model_steps_and_every_octet_is_sent(actions in actions()) {
        let mut model = Model::new();
        for action in actions {
            model.step(action)?;
        }
        model.step(Action::Open)?;
        for _ in 0..=HOLD_LIMIT {
            while model.can_cut() {
                model.step(Action::Cut)?;
            }
            model.step(Action::Tick)?;
        }
        prop_assert!(model.queue.is_empty(), "AllIsSent");
    }

    #[test]
    fn every_write_is_counted_in_one_frame(actions in actions()) {
        let mut stream = Stream::new(ticks(HOLD_LIMIT));
        let now = Instant::now();
        let mut written = 0;
        let mut counted = 0;
        for action in actions {
            match action {
                Action::Write(octets) => {
                    stream.write(now, vec![0; octets].into());
                    written += 1;
                }
                Action::Cut => {
                    let frame = stream.cut(now, size(CEILING), Link::Open);
                    counted += frame.map_or(0, |frame| frame.writes);
                }
                _ => {}
            }
            prop_assert_eq!(counted + stream.unsent(), written);
        }
    }
}
