// SPDX-License-Identifier: ISC

use std::collections::VecDeque;

use proptest::prelude::*;

use super::*;
use crate::tests::strategy;
use urf::flexnet::codec::Announcement;
use urf::station::Ssid;
use urf::station::testing::id;

const ROUNDS_TO_REST: u32 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Node {
    Lower,
    Higher,
}

const NODES: [Node; 2] = [Node::Lower, Node::Higher];

impl Node {
    fn other(self) -> Self {
        match self {
            Self::Lower => Self::Higher,
            Self::Higher => Self::Lower,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Called {
    Lower,
    Higher,
    Both,
}

#[derive(Debug, Clone, Copy)]
enum Action {
    Change(Node),
    Tick(Node),
    Read(Node),
}

#[derive(Debug)]
struct End {
    peer: Peer,
    owed: Vec<Entry>,
    changed: Vec<Entry>,
    arrived: Vec<Entry>,
    wire: VecDeque<Message>,
    failed: bool,
}

impl End {
    fn init(local: station::Id, remote: station::Id, caller: Caller) -> Self {
        let ssids = SsidRange::from(local.ssid());
        let mut peer = Peer::new(local.callsign(), ssids, remote, Role::Active, Ticks(0));
        peer.came_up(Ticks(0), caller);
        Self {
            peer,
            owed: Vec::new(),
            changed: Vec::new(),
            arrived: Vec::new(),
            wire: VecDeque::new(),
            failed: false,
        }
    }

    fn turn(&self) -> Option<Turn> {
        match &self.peer.link {
            Link::Begun(exchange) => Some(exchange.turn),
            _ => None,
        }
    }

    fn begun(&self) -> bool {
        self.turn().is_some()
    }

    fn greeted(&self) -> bool {
        self.peer.hello_sent
    }

    fn holds(&self) -> bool {
        self.turn().is_some_and(Turn::is_held)
    }

    fn is_waiting(&self) -> bool {
        matches!(self.turn(), Some(Turn::Waiting { .. }))
    }

    fn held(&self) -> usize {
        usize::from(self.holds())
    }

    fn given(&self) -> usize {
        self.wire
            .iter()
            .filter(|message| {
                matches!(message, Message::Routes(routes)
                    if routes.suffix() == Some(Suffix::GiveTurn))
            })
            .count()
    }

    fn carry_out(&mut self, effects: Effects) {
        self.failed |= effects.link.is_some();
        self.wire.extend(effects.messages);
        for news in effects.table {
            match news {
                News::Announced(entries) => self.arrived.extend(entries),
                News::Sent(entries) => {
                    let rest = self.owed.split_off(entries.len());
                    assert_eq!(self.owed, entries);
                    self.owed = rest;
                }
                News::Forget
                | News::Range(_)
                | News::Cost(_)
                | News::Ceiling(_)
                | News::CeilingSent(_)
                | News::Pause
                | News::Resume => {}
            }
        }
    }
}

#[derive(Debug)]
struct Model {
    now: Ticks,
    lower: End,
    higher: End,
}

impl Model {
    fn init(called: Called) -> Self {
        let (lower, higher) = (id("KZ2X-3"), id("KZ2X-4"));
        let placed = Caller::Local { took: Ticks(4) };
        let (lower_caller, higher_caller) = match called {
            Called::Lower => (placed, Caller::Remote),
            Called::Higher => (Caller::Remote, placed),
            Called::Both => (Caller::Remote, Caller::Remote),
        };
        Self {
            now: Ticks(0),
            lower: End::init(lower, higher, lower_caller),
            higher: End::init(higher, lower, higher_caller),
        }
    }

    fn relaxed(self) -> Self {
        let relaxed = |end: End| End { peer: end.peer.held_to(Rules::Relaxed), ..end };
        Self { now: self.now, lower: relaxed(self.lower), higher: relaxed(self.higher) }
    }

    fn end(&mut self, node: Node) -> &mut End {
        match node {
            Node::Lower => &mut self.lower,
            Node::Higher => &mut self.higher,
        }
    }

    fn next(&mut self, action: Action) {
        let waited = [self.lower.is_waiting(), self.higher.is_waiting()];
        match action {
            Action::Change(node) => self.change(node),
            Action::Tick(node) => self.tick(node),
            Action::Read(node) => self.read(node),
        }
        self.never_fails();
        self.one_holder();
        self.one_turn();
        self.asked_is_given_and_nothing_else(waited);
    }

    fn change(&mut self, node: Node) {
        let nth = self.lower.changed.len() + self.higher.changed.len() + 1;
        let cost = NonZeroU32::new(nth as u32).expect("counted from 1");
        let end = self.end(node);
        let entry = Entry {
            callsign: "N7LEM".parse().expect("a callsign"),
            ssids: SsidRange::from(Ssid::S0),
            announcement: Announcement::Cost(cost),
        };
        end.changed.push(entry);
        end.owed.push(entry);
    }

    fn tick(&mut self, node: Node) {
        self.now = self.now + Ticks(1);
        let now = self.now;
        let end = self.end(node);
        let effects =
            end.peer.tick(Tick { now, waiting: end.wire.len(), ceiling: None, owed: &end.owed });
        end.carry_out(effects);
    }

    fn read(&mut self, node: Node) {
        let now = self.now;
        if let Some(message) = self.end(node.other()).wire.pop_front() {
            let end = self.end(node);
            let effects = end.peer.read(now, &message);
            end.carry_out(effects);
        }
    }

    fn run_to_rest(&mut self) {
        for _ in 0..ROUNDS_TO_REST {
            for node in NODES {
                self.next(Action::Tick(node));
            }
            for node in NODES {
                while !self.end(node.other()).wire.is_empty() {
                    self.next(Action::Read(node));
                }
            }
        }
    }

    fn never_fails(&self) {
        assert!(!self.lower.failed && !self.higher.failed, "NeverFails: {self:?}");
    }

    fn one_holder(&self) {
        assert!(!(self.lower.holds() && self.higher.holds()), "OneHolder: {self:?}");
    }

    fn one_turn(&self) {
        if self.lower.begun() && self.higher.begun() {
            let turns =
                self.lower.held() + self.higher.held() + self.lower.given() + self.higher.given();
            assert_eq!(turns, 1, "OneTurn: {self:?}");
        }
    }

    fn asked_is_given_and_nothing_else(&self, waited: [bool; 2]) {
        for (end, waited) in [&self.lower, &self.higher].into_iter().zip(waited) {
            let accumulates = matches!(end.turn(), Some(Turn::Accumulate { .. }));
            assert!(!waited || end.is_waiting() || accumulates, "AskedIsGiven: {self:?}");
        }
    }

    fn both_begin(&self) {
        for end in [&self.lower, &self.higher] {
            assert!(end.begun() && end.greeted(), "BothBegin: {self:?}");
        }
    }

    fn asked_is_given(&self) {
        assert!(!self.lower.is_waiting() && !self.higher.is_waiting(), "AskedIsGiven: {self:?}");
    }

    fn all_is_sent(&self) {
        for (end, other) in [(&self.lower, &self.higher), (&self.higher, &self.lower)] {
            assert!(end.owed.is_empty() && end.wire.is_empty(), "AllIsSent: {self:?}");
            assert_eq!(other.arrived, end.changed, "AllIsSent");
        }
    }
}

fn node() -> impl Strategy<Value = Node> {
    prop_oneof![Just(Node::Lower), Just(Node::Higher)]
}

fn called() -> impl Strategy<Value = Called> {
    prop_oneof![Just(Called::Lower), Just(Called::Higher), Just(Called::Both)]
}

fn action() -> impl Strategy<Value = Action> {
    prop_oneof![
        1 => node().prop_map(Action::Change),
        3 => node().prop_map(Action::Tick),
        3 => node().prop_map(Action::Read),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn two_peers_keep_the_invariants_of_flexnet_link(
        called in called(),
        actions in prop::collection::vec(action(), 0..200),
    ) {
        let mut model = Model::init(called);
        for action in actions {
            model.next(action);
        }
        model.run_to_rest();
        model.both_begin();
        model.asked_is_given();
        model.all_is_sent();
    }

    #[test]
    fn two_peers_relaxed_about_each_other_keep_the_invariants_of_flexnet_link(
        called in called(),
        actions in prop::collection::vec(action(), 0..200),
    ) {
        let mut model = Model::init(called).relaxed();
        for action in actions {
            model.next(action);
        }
        model.run_to_rest();
        model.both_begin();
        model.asked_is_given();
        model.all_is_sent();
    }
}
