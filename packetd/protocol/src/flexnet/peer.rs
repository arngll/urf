// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::num::NonZeroU32;

use urf::station::{self, Callsign};

use super::Permits;
use super::wire::{Ceiling, Entry, Flags, Hello, Message, Routes, SsidRange, Suffix, Ticks};

const LONGEST_CALL: Ticks = Ticks(600);
const LONGEST_WAIT_FOR_HELLO: Ticks = Ticks(600);
const LONGEST_WAIT_FOR_ANSWER: Ticks = Ticks(3000);
const LONGEST_WAIT_FOR_TURN: Ticks = Ticks(3000);
const UNTIL_PLACED_AGAIN: Ticks = Ticks(1800);
const UNTIL_CALLER_PROBES: Ticks = Ticks(50);
const GATHERING: Ticks = Ticks(10);

const MOST_FRAMES_WAITING: usize = 6;
const SAMPLES_KEPT: usize = 16;
const SHORTEST_SAMPLE: u32 = 1;
const LONGEST_SAMPLE: u32 = 4095;
const COST_OF_LONGEST_DELAY: u32 = 96;

const STARTING_CEILING: Ceiling = Ceiling { highest_cost: 3000, resend: false };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Active,
    Passive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    Local { took: Ticks },
    Remote,
}

#[derive(Debug, Clone, Copy)]
pub struct Tick<'a> {
    pub now: Ticks,
    pub waiting: usize,
    pub ceiling: Ceiling,
    pub owed: &'a [Entry],
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[must_use = "ignoring effects loses messages and what the table has to know"]
pub struct Effects {
    pub messages: Vec<Message>,
    pub table: Vec<News>,
    pub link: Option<LinkRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum News {
    Forget,
    Range(SsidRange),
    Cost(NonZeroU32),
    Announced(Vec<Entry>),
    Ceiling(Ceiling),
    Pause,
    Resume,
    Sent(Vec<Entry>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkRequest {
    Place,
    Drop,
}

#[derive(Debug)]
pub struct Peer {
    hello: Hello,
    local: station::Id,
    remote: station::Id,
    role: Role,
    link: Link,
}

impl Peer {
    pub fn new(
        callsign: Callsign,
        ssids: SsidRange,
        remote: station::Id,
        role: Role,
        now: Ticks,
    ) -> Self {
        let flags = Flags::new().with_extended(is_extended(callsign));
        Self {
            hello: Hello { highest: ssids.highest(), flags },
            local: station::Id::new(callsign, ssids.lowest()),
            remote,
            role,
            link: Link::down(role, now),
        }
    }

    pub fn came_up(&mut self, now: Ticks, caller: Caller) {
        self.link = match caller {
            Caller::Local { took } => {
                Link::Called { since: now, timing: Timing::starting_with(took + took) }
            }
            Caller::Remote => Link::Answered { since: now, timing: Timing::default(), told: None },
        };
    }

    pub fn was_reset(&mut self, now: Ticks) -> Effects {
        self.came_up(now, Caller::Remote);
        Effects { table: vec![News::Forget], ..Effects::default() }
    }

    pub fn went_down(&mut self, now: Ticks) -> Effects {
        self.fail(now)
    }

    pub fn heard_another_pid(&mut self, now: Ticks) -> Effects {
        self.fail(now)
    }

    pub fn read(&mut self, now: Ticks, message: &Message) -> Effects {
        match self.news(now, message) {
            Ok(table) => Effects { table, ..Effects::default() },
            Err(Fault) => self.fail(now),
        }
    }

    pub fn permits(&self, now: Ticks, waiting: usize) -> Permits {
        let cost_is_settled = match &self.link {
            Link::Begun(exchange) => exchange.probe.is_later_than(now),
            Link::Down { .. }
            | Link::Placing { .. }
            | Link::Called { .. }
            | Link::Answered { .. } => false,
        };
        Permits { new_routes: cost_is_settled && waiting == 0, lower_costs: cost_is_settled }
    }

    pub fn tick(&mut self, tick: Tick<'_>) -> Effects {
        self.advance(tick).unwrap_or_else(|Fault| self.fail(tick.now))
    }

    fn fail(&mut self, now: Ticks) -> Effects {
        self.link = Link::down(self.role, now + UNTIL_PLACED_AGAIN);
        Effects { messages: Vec::new(), table: vec![News::Forget], link: Some(LinkRequest::Drop) }
    }

    fn news(&mut self, now: Ticks, message: &Message) -> Result<Vec<News>, Fault> {
        match (message, &mut self.link) {
            (Message::Hello(theirs), _) => self.begin(now, *theirs),
            (
                Message::Probe,
                Link::Called { timing, .. }
                | Link::Answered { timing, .. }
                | Link::Begun(Exchange { timing, .. }),
            ) => {
                timing.answer_due = true;
                Ok(Vec::new())
            }
            (Message::LinkTime(mean), Link::Begun(exchange)) => {
                Ok(vec![News::Cost(exchange.timed(now, *mean))])
            }
            (Message::Routes(routes), Link::Begun(exchange)) => exchange.take(routes),
            (Message::Ceiling(ceiling), Link::Begun(_)) => Ok(vec![News::Ceiling(*ceiling)]),
            (
                _,
                Link::Down { .. }
                | Link::Placing { .. }
                | Link::Called { .. }
                | Link::Answered { .. },
            ) => Ok(Vec::new()),
        }
    }

    fn begin(&mut self, now: Ticks, theirs: Hello) -> Result<Vec<News>, Fault> {
        if self.hello.flags.extended() && !theirs.flags.extended() {
            return Err(Fault);
        }
        let (timing, told, probe) = match &mut self.link {
            Link::Down { .. } | Link::Placing { .. } => return Ok(Vec::new()),
            Link::Called { timing, .. } => {
                (timing, None, Probe::Next { at: now + UNTIL_CALLER_PROBES })
            }
            Link::Answered { timing, told, .. } => (timing, *told, Probe::Next { at: now }),
            Link::Begun(Exchange { timing, told, probe, .. }) => (timing, *told, *probe),
        };
        let timing = std::mem::take(timing);
        let turn = Turn::first(self.local, self.remote);
        self.link = Link::Begun(Exchange { timing, told, probe, turn });

        let lowest = self.remote.ssid();
        let range = SsidRange::new(lowest, theirs.highest).unwrap_or(SsidRange::from(lowest));
        Ok(vec![News::Forget, News::Range(range)])
    }

    fn advance(&mut self, tick: Tick<'_>) -> Result<Effects, Fault> {
        let now = tick.now;
        match &mut self.link {
            Link::Down { place_at: Some(at) } if *at <= now => {
                self.link = Link::Placing { since: now };
                Ok(Effects { link: Some(LinkRequest::Place), ..Effects::default() })
            }
            Link::Placing { since } if now - *since > LONGEST_CALL => Err(Fault),
            Link::Called { since, .. } | Link::Answered { since, .. }
                if now - *since >= LONGEST_WAIT_FOR_HELLO =>
            {
                Err(Fault)
            }
            Link::Down { .. } | Link::Placing { .. } | Link::Called { .. } => {
                Ok(Effects::default())
            }
            Link::Answered { timing, told, .. } => {
                let mut queue = Queue::behind(tick.waiting);
                queue.send_due(self.hello, tick.ceiling, told, timing);
                Ok(Effects { messages: queue.messages, ..Effects::default() })
            }
            Link::Begun(exchange) => exchange.advance(self.hello, tick),
        }
    }
}

fn is_extended(callsign: Callsign) -> bool {
    let last_digit = callsign.as_bytes().iter().rposition(u8::is_ascii_digit);
    last_digit.is_some_and(|at| at >= 3)
}

#[derive(Debug)]
struct Fault;

#[derive(Debug)]
enum Link {
    Down { place_at: Option<Ticks> },
    Placing { since: Ticks },
    Called { since: Ticks, timing: Timing },
    Answered { since: Ticks, timing: Timing, told: Option<Ceiling> },
    Begun(Exchange),
}

impl Link {
    fn down(role: Role, place_at: Ticks) -> Self {
        let place_at = match role {
            Role::Active => Some(place_at),
            Role::Passive => None,
        };
        Self::Down { place_at }
    }
}

#[derive(Debug)]
struct Exchange {
    timing: Timing,
    told: Option<Ceiling>,
    probe: Probe,
    turn: Turn,
}

impl Exchange {
    fn timed(&mut self, now: Ticks, theirs: Ticks) -> NonZeroU32 {
        match self.probe {
            Probe::Next { .. } => self.timing.cost(theirs),
            Probe::Unanswered { since } => {
                self.timing.add(now - since);
                let cost = self.timing.cost(theirs);
                self.probe = Probe::Next { at: now + until_next_probe(cost) };
                cost
            }
        }
    }

    fn take(&mut self, routes: &Routes) -> Result<Vec<News>, Fault> {
        let entries = routes.entries();
        if !entries.is_empty() && self.turn.is_held() {
            return Err(Fault);
        }
        self.turn = self.turn.after(routes.suffix())?;

        let mut news = Vec::new();
        if !entries.is_empty() {
            news.push(News::Announced(entries.to_vec()));
        }
        match routes.suffix() {
            Some(Suffix::Pause) => news.push(News::Pause),
            Some(Suffix::Resume) => news.push(News::Resume),
            Some(Suffix::AskForTurn | Suffix::GiveTurn) | None => {}
        }
        Ok(news)
    }

    fn advance(&mut self, hello: Hello, tick: Tick<'_>) -> Result<Effects, Fault> {
        let Tick { now, waiting, ceiling, owed } = tick;
        if self.probe.is_overdue(now) || self.turn.is_overdue(now) {
            return Err(Fault);
        }

        let mut queue = Queue::behind(waiting);
        queue.send_due(hello, ceiling, &mut self.told, &mut self.timing);
        if self.probe.is_due(now) && queue.send(Message::Probe) {
            self.probe = Probe::Unanswered { since: now };
        }

        let routes = self.turn.offer(now, owed, queue.room);
        let sent: Vec<Entry> =
            routes.iter().flat_map(|message| message.entries().iter().copied()).collect();
        queue.messages.extend(routes.into_iter().map(Message::Routes));
        let table = if sent.is_empty() { Vec::new() } else { vec![News::Sent(sent)] };
        Ok(Effects { messages: queue.messages, table, link: None })
    }
}

#[derive(Debug)]
struct Queue {
    room: usize,
    messages: Vec<Message>,
}

impl Queue {
    fn behind(waiting: usize) -> Self {
        Self { room: MOST_FRAMES_WAITING.saturating_sub(waiting), messages: Vec::new() }
    }

    fn send(&mut self, message: Message) -> bool {
        if self.room == 0 {
            return false;
        }
        self.room -= 1;
        self.messages.push(message);
        true
    }

    fn send_due(
        &mut self,
        hello: Hello,
        ceiling: Ceiling,
        told: &mut Option<Ceiling>,
        timing: &mut Timing,
    ) {
        if told.is_none() && self.send(Message::Hello(hello)) {
            *told = Some(STARTING_CEILING);
        }
        if *told != Some(ceiling) && self.send(Message::Ceiling(ceiling)) {
            *told = Some(ceiling);
        }
        if timing.answer_due && self.send(Message::LinkTime(timing.mean())) {
            timing.answer_due = false;
        }
    }
}

#[derive(Debug, Default)]
struct Timing {
    samples: VecDeque<u32>,
    answer_due: bool,
}

impl Timing {
    fn starting_with(sample: Ticks) -> Self {
        let mut timing = Self::default();
        timing.add(sample);
        timing
    }

    fn add(&mut self, sample: Ticks) {
        if self.samples.len() == SAMPLES_KEPT {
            self.samples.pop_front();
        }
        self.samples.push_back(sample.0.clamp(SHORTEST_SAMPLE, LONGEST_SAMPLE));
    }

    fn mean(&self) -> Ticks {
        let count = self.samples.len() as u32;
        let sum: u32 = self.samples.iter().sum();
        Ticks((sum + count / 2).checked_div(count).unwrap_or(0))
    }

    fn cost(&self, theirs: Ticks) -> NonZeroU32 {
        let ours = self.mean();
        let cost = match theirs {
            Ticks(0) => ours.0,
            Ticks(theirs) => ours.0.saturating_add(theirs).div_ceil(2),
        };
        NonZeroU32::new(cost).unwrap_or(NonZeroU32::MIN)
    }
}

fn until_next_probe(cost: NonZeroU32) -> Ticks {
    Ticks(32 * (cost.get().min(COST_OF_LONGEST_DELAY) + 4))
}

#[derive(Debug, Clone, Copy)]
enum Probe {
    Next { at: Ticks },
    Unanswered { since: Ticks },
}

impl Probe {
    fn is_later_than(self, now: Ticks) -> bool {
        matches!(self, Self::Next { at } if at > now)
    }

    fn is_due(self, now: Ticks) -> bool {
        matches!(self, Self::Next { at } if at <= now)
    }

    fn is_overdue(self, now: Ticks) -> bool {
        matches!(self, Self::Unanswered { since } if now - since >= LONGEST_WAIT_FOR_ANSWER)
    }
}

#[derive(Debug, Clone, Copy)]
enum Turn {
    Accumulate { gathering_since: Option<Ticks> },
    Need,
    Waiting { since: Ticks },
    Ending,
}

impl Turn {
    fn first(local: station::Id, remote: station::Id) -> Self {
        if local < remote { Self::Accumulate { gathering_since: None } } else { Self::Need }
    }

    fn is_held(self) -> bool {
        matches!(self, Self::Accumulate { .. } | Self::Ending)
    }

    fn is_overdue(self, now: Ticks) -> bool {
        matches!(self, Self::Waiting { since } if now - since >= LONGEST_WAIT_FOR_TURN)
    }

    fn after(self, suffix: Option<Suffix>) -> Result<Self, Fault> {
        match (suffix, self) {
            (None | Some(Suffix::Pause | Suffix::Resume), now) => Ok(now),
            (Some(Suffix::AskForTurn), Self::Accumulate { .. }) => Ok(Self::Ending),
            (Some(Suffix::GiveTurn), Self::Waiting { .. }) => {
                Ok(Self::Accumulate { gathering_since: None })
            }
            (Some(Suffix::GiveTurn), Self::Need) => Ok(Self::Ending),
            (Some(Suffix::AskForTurn), Self::Need | Self::Waiting { .. } | Self::Ending)
            | (Some(Suffix::GiveTurn), Self::Accumulate { .. } | Self::Ending) => Err(Fault),
        }
    }

    fn offer(&mut self, now: Ticks, owed: &[Entry], room: usize) -> Vec<Routes> {
        match self {
            Self::Accumulate { gathering_since } => {
                let since = gathering_since.unwrap_or(now);
                let mut messages = Routes::pack(owed.iter().copied(), None);
                if now - since < GATHERING {
                    messages.retain(Routes::is_full);
                }
                messages.truncate(room);

                let sent: usize = messages.iter().map(|message| message.entries().len()).sum();
                *gathering_since = if sent < owed.len() { Some(since) } else { None };
                messages
            }
            Self::Need if !owed.is_empty() && room > 0 => {
                *self = Self::Waiting { since: now };
                Routes::pack([], Some(Suffix::AskForTurn))
            }
            Self::Need | Self::Waiting { .. } => Vec::new(),
            Self::Ending => {
                let mut messages = Routes::pack(owed.iter().copied(), Some(Suffix::GiveTurn));
                messages.truncate(room);
                if messages.last().and_then(Routes::suffix) == Some(Suffix::GiveTurn) {
                    *self = Self::Need;
                }
                messages
            }
        }
    }
}

#[cfg(test)]
mod link_tests;
#[cfg(test)]
mod tests;
