// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::num::NonZeroU32;

use urf::flexnet::Rules;
use urf::flexnet::codec::{Ceiling, Entry, Flags, Hello, Message, Routes, Suffix, Ticks};
use urf::station::{self, Callsign, Ssid, SsidRange};

use super::Permits;

const LONGEST_CALL: Ticks = Ticks(600);
const LONGEST_WAIT_FOR_HELLO: Ticks = Ticks(600);
const LONGEST_WAIT_FOR_ANSWER: Ticks = Ticks(3000);
const LONGEST_WAIT_FOR_TURN: Ticks = Ticks(3000);
const UNTIL_PLACED_AGAIN: Ticks = Ticks(1800);
const UNTIL_CALLER_PROBES: Ticks = Ticks(50);
const GATHERING: Ticks = Ticks(10);
const UNTIL_ANSWERED_AGAIN: Ticks = Ticks(600);
const UNTIL_ASKED_AGAIN: Ticks = Ticks(300);

const SHORTEST_DOUBTED_LINK_TIME: Ticks = Ticks(600);
const SHORTEST_CONFIRMING_MEAN: Ticks = Ticks(300);
const TIMES_ASKED_AGAIN: u8 = 5;

const MOST_FRAMES_WAITING: usize = 6;
const SAMPLES_KEPT: usize = 16;
const SHORTEST_SAMPLE: u32 = 1;
const LONGEST_SAMPLE: u32 = 4095;
const COST_OF_LONGEST_DELAY: u32 = 96;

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
    pub ceiling: Option<Ceiling>,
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
    CeilingSent(Ceiling),
    Sent(Vec<Entry>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkRequest {
    Place,
    Leave,
    Drop,
}

#[derive(Debug)]
pub struct Peer {
    hello: Hello,
    local: station::Id,
    remote: station::Id,
    role: Role,
    rules: Rules,
    link: Link,
    hello_sent: bool,
    last_hello_at: Option<Ticks>,
    last_given_back_at: Option<Ticks>,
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
            rules: Rules::Strict,
            link: Link::down(role, now),
            hello_sent: false,
            last_hello_at: None,
            last_given_back_at: None,
        }
    }

    #[must_use]
    pub fn held_to(self, rules: Rules) -> Self {
        Self { rules, ..self }
    }

    pub fn rules(&self) -> Rules {
        self.rules
    }

    pub fn link_is_new(&mut self) {
        if matches!(self.link, Link::Down { .. } | Link::Placing { .. }) {
            self.hello_sent = false;
        }
    }

    pub fn came_up(&mut self, now: Ticks, caller: Caller) {
        self.link = match caller {
            Caller::Local { took } => {
                self.hello_sent = false;
                Link::Called { since: now, timing: Timing::starting_with(took + took) }
            }
            Caller::Remote => Link::Answered { since: now, timing: Timing::default() },
        };
    }

    pub fn was_reset(&mut self, now: Ticks) -> Effects {
        self.hello_sent = false;
        self.came_up(now, Caller::Remote);
        Effects { table: vec![News::Forget], ..Effects::default() }
    }

    pub fn went_down(&mut self, now: Ticks) -> Effects {
        self.hello_sent = false;
        let table = match &self.link {
            Link::Down { .. } => return Effects::default(),
            Link::Placing { .. } | Link::Called { .. } | Link::Answered { .. } => Vec::new(),
            Link::Begun(_) => vec![News::Forget],
        };
        self.link = Link::down(self.role, now + UNTIL_PLACED_AGAIN);
        Effects { table, ..Effects::default() }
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
        let had_sent_hello = self.hello_sent;
        let effects = self.advance(tick).unwrap_or_else(|Fault| self.fail(tick.now));
        if self.hello_sent && !had_sent_hello {
            self.last_hello_at = Some(tick.now);
        }
        effects
    }

    fn fail(&mut self, now: Ticks) -> Effects {
        match &self.link {
            Link::Called { .. } | Link::Answered { .. } => self.leave(now),
            Link::Down { .. } | Link::Placing { .. } | Link::Begun(_) => {
                Effects { link: Some(LinkRequest::Drop), ..self.went_down(now) }
            }
        }
    }

    fn leave(&mut self, now: Ticks) -> Effects {
        self.link = Link::down(self.role, now + UNTIL_PLACED_AGAIN);
        Effects { link: Some(LinkRequest::Leave), ..Effects::default() }
    }

    fn news(&mut self, now: Ticks, message: &Message) -> Result<Vec<News>, Fault> {
        match (message, &mut self.link) {
            (Message::Hello(Hello { highest, flags }), _) => {
                self.begin(now, *highest, Some(*flags))
            }
            (Message::HelloWithoutFlags(highest), _) => self.begin(now, *highest, None),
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
                Ok(exchange.timed(now, *mean).map(News::Cost).into_iter().collect())
            }
            (Message::Routes(routes), Link::Begun(exchange)) => match self.rules {
                Rules::Strict => exchange.take(routes),
                Rules::Relaxed => {
                    Ok(exchange.take_in_any_turn(now, routes, &mut self.last_given_back_at))
                }
            },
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

    fn begin(
        &mut self,
        now: Ticks,
        highest: Ssid,
        flags: Option<Flags>,
    ) -> Result<Vec<News>, Fault> {
        if self.hello.flags.extended() && flags.is_some_and(|flags| !flags.extended()) {
            return Err(Fault);
        }
        let (placer, timing) = match &mut self.link {
            Link::Down { .. } | Link::Placing { .. } => return Ok(Vec::new()),
            Link::Called { timing, .. } => (Placer::Local, timing),
            Link::Answered { timing, .. } => (Placer::Remote, timing),
            Link::Begun(Exchange { placer, timing, .. }) => {
                if self.rules == Rules::Relaxed && may_answer_again(self.last_hello_at, now) {
                    self.hello_sent = false;
                }
                (*placer, timing)
            }
        };
        let timing = std::mem::take(timing);
        let probe = Probe::Next { at: now + placer.until_first_probe() };
        let turn = Turn::first(self.local, self.remote);
        let doubts_left = match flags {
            Some(_) => 0,
            None => TIMES_ASKED_AGAIN,
        };
        self.link = Link::Begun(Exchange { placer, timing, probe, turn, doubts_left });

        let lowest = self.remote.ssid();
        let range = SsidRange::new(lowest, highest).unwrap_or(SsidRange::from(lowest));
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
            Link::Answered { timing, .. } => {
                let mut queue = Queue::behind(tick.waiting);
                queue.send_due(self.hello, tick.ceiling, &mut self.hello_sent, timing);
                Ok(queue.effects)
            }
            Link::Begun(exchange) => exchange.advance(self.hello, &mut self.hello_sent, tick),
        }
    }
}

fn is_extended(callsign: Callsign) -> bool {
    let last_digit = callsign.as_bytes().iter().rposition(u8::is_ascii_digit);
    last_digit.is_none_or(|at| at >= 3)
}

fn may_answer_again(last: Option<Ticks>, now: Ticks) -> bool {
    last.is_none_or(|last| now - last >= UNTIL_ANSWERED_AGAIN)
}

#[derive(Debug)]
struct Fault;

#[derive(Debug)]
enum Link {
    Down { place_at: Option<Ticks> },
    Placing { since: Ticks },
    Called { since: Ticks, timing: Timing },
    Answered { since: Ticks, timing: Timing },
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

#[derive(Debug, Clone, Copy)]
enum Placer {
    Local,
    Remote,
}

impl Placer {
    fn until_first_probe(self) -> Ticks {
        match self {
            Self::Local => UNTIL_CALLER_PROBES,
            Self::Remote => Ticks(0),
        }
    }
}

#[derive(Debug)]
struct Exchange {
    placer: Placer,
    timing: Timing,
    probe: Probe,
    turn: Turn,
    doubts_left: u8,
}

impl Exchange {
    fn timed(&mut self, now: Ticks, theirs: Ticks) -> Option<NonZeroU32> {
        match self.probe {
            Probe::Next { .. } => (!self.doubts(theirs)).then(|| self.timing.cost(theirs)),
            Probe::Unanswered { since } => {
                self.timing.add(now - since);
                if self.doubts(theirs) {
                    self.doubts_left -= 1;
                    self.probe = Probe::Next { at: now + UNTIL_ASKED_AGAIN };
                    return None;
                }
                let cost = self.timing.cost(theirs);
                self.probe = Probe::Next { at: now + until_next_probe(cost) };
                Some(cost)
            }
        }
    }

    fn doubts(&self, theirs: Ticks) -> bool {
        self.doubts_left > 0
            && theirs >= SHORTEST_DOUBTED_LINK_TIME
            && self.timing.mean() < SHORTEST_CONFIRMING_MEAN
    }

    fn take(&mut self, routes: &Routes) -> Result<Vec<News>, Fault> {
        let entries = routes.entries();
        if !entries.is_empty() && self.turn.is_held() {
            return Err(Fault);
        }
        self.turn = self.turn.after(routes.suffix())?;
        Ok(Self::told_by(routes))
    }

    fn take_in_any_turn(
        &mut self,
        now: Ticks,
        routes: &Routes,
        last_given_back_at: &mut Option<Ticks>,
    ) -> Vec<News> {
        let is_unasked = routes.suffix() == Some(Suffix::GiveTurn) && self.turn.is_elsewhere();
        if !is_unasked {
            self.turn = self.turn.after_any(routes.suffix());
        } else if may_answer_again(*last_given_back_at, now) {
            *last_given_back_at = Some(now);
            self.turn = Turn::Ending;
        }
        Self::told_by(routes)
    }

    fn told_by(routes: &Routes) -> Vec<News> {
        let entries = routes.entries();
        let mut news = Vec::new();
        if !entries.is_empty() {
            news.push(News::Announced(entries.to_vec()));
        }
        match routes.suffix() {
            Some(Suffix::Pause) => news.push(News::Pause),
            Some(Suffix::Resume) => news.push(News::Resume),
            Some(Suffix::AskForTurn | Suffix::GiveTurn) | None => {}
        }
        news
    }

    fn advance(
        &mut self,
        hello: Hello,
        hello_sent: &mut bool,
        tick: Tick<'_>,
    ) -> Result<Effects, Fault> {
        let Tick { now, waiting, ceiling, owed } = tick;
        if self.probe.is_overdue(now) || self.turn.is_overdue(now) {
            return Err(Fault);
        }

        let mut queue = Queue::behind(waiting);
        queue.send_due(hello, ceiling, hello_sent, &mut self.timing);
        if self.probe.is_due(now) && queue.send(Message::Probe) {
            self.probe = Probe::Unanswered { since: now };
        }

        let routes = self.turn.offer(now, owed, queue.room);
        let sent: Vec<Entry> =
            routes.iter().flat_map(|message| message.entries().iter().copied()).collect();
        let mut effects = queue.effects;
        effects.messages.extend(routes.into_iter().map(Message::Routes));
        if !sent.is_empty() {
            effects.table.push(News::Sent(sent));
        }
        Ok(effects)
    }
}

#[derive(Debug)]
struct Queue {
    room: usize,
    effects: Effects,
}

impl Queue {
    fn behind(waiting: usize) -> Self {
        Self { room: MOST_FRAMES_WAITING.saturating_sub(waiting), effects: Effects::default() }
    }

    fn send(&mut self, message: Message) -> bool {
        if self.room == 0 {
            return false;
        }
        self.room -= 1;
        self.effects.messages.push(message);
        true
    }

    fn send_due(
        &mut self,
        hello: Hello,
        ceiling: Option<Ceiling>,
        hello_sent: &mut bool,
        timing: &mut Timing,
    ) {
        if !*hello_sent && self.send(Message::Hello(hello)) {
            *hello_sent = true;
        }
        if let Some(ceiling) = ceiling
            && self.send(Message::Ceiling(ceiling))
        {
            self.effects.table.push(News::CeilingSent(ceiling));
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
    Granting,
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

    fn is_elsewhere(self) -> bool {
        matches!(self, Self::Need | Self::Granting)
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
            (Some(Suffix::GiveTurn), Self::Need | Self::Granting) => Ok(Self::Ending),
            (
                Some(Suffix::AskForTurn),
                Self::Need | Self::Granting | Self::Waiting { .. } | Self::Ending,
            )
            | (Some(Suffix::GiveTurn), Self::Accumulate { .. } | Self::Ending) => Err(Fault),
        }
    }

    fn after_any(self, suffix: Option<Suffix>) -> Self {
        match (suffix, self) {
            (Some(Suffix::AskForTurn), Self::Need) => Self::Granting,
            (suffix, now) => now.after(suffix).unwrap_or(now),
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
            Self::Granting if room > 0 => {
                *self = Self::Need;
                Routes::pack([], Some(Suffix::GiveTurn))
            }
            Self::Need | Self::Granting | Self::Waiting { .. } => Vec::new(),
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
mod relaxed_tests;
#[cfg(test)]
mod tests;
