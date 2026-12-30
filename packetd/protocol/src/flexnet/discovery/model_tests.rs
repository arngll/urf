// SPDX-License-Identifier: ISC

use proptest::prelude::*;
use urf::station::testing::id;

use super::*;
use crate::tests::strategy;

const MINUTE: Ticks = Ticks(600);
const PERIOD_IN_MINUTES: u32 = 5;
const UNTIL_PLACED_AGAIN: Ticks = Ticks(1800);
const MINUTES_TO_JOIN: u32 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Node {
    Lo,
    Hi,
}

const NODES: [Node; 2] = [Node::Lo, Node::Hi];

impl Node {
    fn other(self) -> Self {
        match self {
            Self::Lo => Self::Hi,
            Self::Hi => Self::Lo,
        }
    }

    fn via(self) -> Via<()> {
        let address = match self {
            Self::Lo => "KZ2X-3",
            Self::Hi => "N7LEM",
        };
        Via { id: id(address), port: () }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Link {
    Down,
    Asked,
    Plain,
    Up,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Announce(Node),
    Hear(Node),
    Lose(Node),
    Place,
    Answered,
    Unanswered,
    Forget(Node),
    Fails,
    Minute,
}

#[derive(Debug)]
struct End {
    discovery: Discovery<()>,
    first_announces: Ticks,
    on_air: bool,
}

#[derive(Debug)]
struct Model {
    now: Ticks,
    lo: End,
    hi: End,
    link: Link,
    place_at: Ticks,
    answers: u32,
}

impl Model {
    fn init(first_minutes: [u32; 2]) -> Self {
        let [lo, hi] =
            [(Node::Lo, first_minutes[0]), (Node::Hi, first_minutes[1])].map(|(node, minute)| {
                End {
                    discovery: Discovery::new(node.via().id, [()]),
                    first_announces: Ticks(minute * MINUTE.0),
                    on_air: false,
                }
            });
        Self { now: Ticks(0), lo, hi, link: Link::Down, place_at: Ticks(0), answers: 0 }
    }

    fn end(&mut self, node: Node) -> &mut End {
        match node {
            Node::Lo => &mut self.lo,
            Node::Hi => &mut self.hi,
        }
    }

    fn lists(&mut self, node: Node) -> bool {
        self.end(node).discovery.has_found(node.other().via())
    }

    fn is_linked(&self, node: Node) -> bool {
        match node {
            Node::Lo => matches!(self.link, Link::Plain | Link::Up),
            Node::Hi => self.link == Link::Up,
        }
    }

    fn next(&mut self, action: Action) {
        let was_up = self.link == Link::Up;
        match action {
            Action::Announce(node) => self.announce(node),
            Action::Hear(node) => self.hear(node),
            Action::Lose(node) => self.end(node).on_air = false,
            Action::Place => self.place(),
            Action::Answered => self.answered(),
            Action::Unanswered if self.link == Link::Asked => self.goes_down(),
            Action::Forget(node) => self.forget(node),
            Action::Fails if self.link == Link::Up => self.goes_down(),
            Action::Unanswered | Action::Fails => {}
            Action::Minute => self.minute(),
        }
        assert!(self.answers <= 2, "NoStorm: {self:?}");
        let still_up = self.link == Link::Up;
        assert!(!was_up || still_up || action == Action::Fails, "LinkedAreKept: {self:?}");
    }

    fn announce(&mut self, node: Node) {
        let now = self.now;
        let end = self.end(node);
        let first = end.first_announces;
        if !end.discovery.announcements_due(now, |()| now >= first).is_empty() {
            end.on_air = true;
            self.answers = 0;
        }
    }

    fn hear(&mut self, node: Node) {
        if !std::mem::take(&mut self.end(node.other()).on_air) {
            return;
        }
        let now = self.now;
        let sender = if self.lists(node) { Sender::FoundHere } else { Sender::New };
        let found = self.end(node).discovery.heard(now, node.other().via(), sender);
        if let Some(Found { role, first_call }) = found {
            self.end(node).on_air = true;
            self.answers += 1;
            match node {
                Node::Lo => {
                    assert_eq!(role, Role::Active);
                    self.place_at = first_call;
                }
                Node::Hi => assert_eq!(role, Role::Passive),
            }
        }
    }

    fn place(&mut self) {
        let within_this_minute = self.place_at < self.now + MINUTE;
        let air_is_clear = !self.lo.on_air && !self.hi.on_air;
        if self.lists(Node::Lo) && self.link == Link::Down && within_this_minute && air_is_clear {
            self.link = Link::Asked;
        }
    }

    fn answered(&mut self) {
        if self.link == Link::Asked {
            self.link = if self.lists(Node::Hi) { Link::Up } else { Link::Plain };
        }
    }

    fn goes_down(&mut self) {
        self.link = Link::Down;
        self.place_at = self.now + UNTIL_PLACED_AGAIN;
    }

    fn forget(&mut self, node: Node) {
        let now = self.now;
        let is_linked = self.is_linked(node);
        let forgotten = self.end(node).discovery.forget_silent(now, |_| is_linked);
        if !forgotten.is_empty() && (node == Node::Lo || self.link == Link::Up) {
            self.link = Link::Down;
        }
    }

    fn settle(&mut self) {
        for node in NODES {
            self.next(Action::Forget(node));
            self.next(Action::Announce(node));
        }
        while self.lo.on_air || self.hi.on_air {
            for node in NODES {
                self.next(Action::Hear(node));
            }
        }
        self.next(Action::Place);
        self.next(Action::Answered);
        for node in NODES {
            self.next(Action::Forget(node));
        }
    }

    fn minute(&mut self) {
        self.settle();
        self.now = self.now + MINUTE;
        if self.link == Link::Plain {
            self.goes_down();
        }
    }
}

fn node() -> impl Strategy<Value = Node> {
    prop_oneof![Just(Node::Lo), Just(Node::Hi)]
}

fn action() -> impl Strategy<Value = Action> {
    prop_oneof![
        3 => node().prop_map(Action::Announce),
        3 => node().prop_map(Action::Hear),
        1 => node().prop_map(Action::Lose),
        3 => Just(Action::Place),
        3 => Just(Action::Answered),
        1 => Just(Action::Unanswered),
        2 => node().prop_map(Action::Forget),
        1 => Just(Action::Fails),
        4 => Just(Action::Minute),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn two_nodes_keep_the_invariants_of_flexnet_neighbors(
        first_minutes in prop::array::uniform2(0..PERIOD_IN_MINUTES),
        actions in prop::collection::vec(action(), 0..200),
    ) {
        let mut model = Model::init(first_minutes);
        for action in actions {
            model.next(action);
        }
        for _ in 0..MINUTES_TO_JOIN {
            model.next(Action::Minute);
        }
        prop_assert_eq!(model.link, Link::Up, "Joined: {:?}", model);
    }
}
