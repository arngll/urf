// SPDX-License-Identifier: ISC

use std::collections::VecDeque;

use proptest::prelude::*;
use urf::station::testing::id;

use super::*;
use crate::tests::strategy;

const ALL: Permits = Permits { new_routes: true, lower_costs: true };
const LONGEST_HOLD: Ticks = Ticks(1800);
const CEILING: u32 = 3000;
const LEAST_RISE_IN_A_ROUND: u32 = 2;
const ROUNDS_FOR_BAD_NEWS: u32 = CEILING / LEAST_RISE_IN_A_ROUND;
const ROUNDS_FOR_GOOD_NEWS: u32 = 100;
const ROUNDS_TO_SETTLE: u32 = ROUNDS_FOR_BAD_NEWS + ROUNDS_FOR_GOOD_NEWS;

const FLEXNET_ROUTES_CFG: Topology =
    Topology { nodes: 4, links: &[[0, 3], [0, 1], [0, 2], [1, 2]] };
const RING_OF_FIVE: Topology =
    Topology { nodes: 5, links: &[[0, 1], [1, 2], [2, 3], [3, 4], [4, 0]] };
const TWO_TRIANGLES_AND_A_TAIL: Topology =
    Topology { nodes: 5, links: &[[0, 1], [0, 2], [1, 2], [1, 3], [2, 3], [3, 4]] };

#[derive(Debug, Clone, Copy)]
struct Topology {
    nodes: usize,
    links: &'static [[usize; 2]],
}

#[derive(Debug, Clone, Copy)]
struct Direction {
    link: usize,
    from: usize,
}

#[derive(Debug, Clone, Copy)]
enum Step {
    Tell(Direction, Permits),
    Hear(Direction),
    HoldEnds(usize),
    Drop(usize),
    Restore(usize),
}

fn direction(links: usize) -> impl Strategy<Value = Direction> {
    (0..links, 0..2usize).prop_map(|(link, from)| Direction { link, from })
}

fn permits() -> impl Strategy<Value = Permits> {
    any::<(bool, bool)>().prop_map(|(new_routes, lower_costs)| Permits { new_routes, lower_costs })
}

fn step(topology: Topology) -> impl Strategy<Value = Step> {
    let links = topology.links.len();
    prop_oneof![
        6 => (direction(links), permits()).prop_map(|(way, permits)| Step::Tell(way, permits)),
        6 => direction(links).prop_map(Step::Hear),
        2 => (0..topology.nodes).prop_map(Step::HoldEnds),
        1 => (0..links).prop_map(Step::Drop),
        1 => (0..links).prop_map(Step::Restore),
    ]
}

fn link_costs(topology: Topology) -> impl Strategy<Value = Vec<u32>> {
    prop::collection::vec(1u32..=50, topology.links.len())
}

struct Link {
    ends: [usize; 2],
    cost: NonZeroU32,
    up: bool,
    wire: [VecDeque<Vec<Entry>>; 2],
}

struct Network {
    nodes: Vec<station::Id>,
    tables: Vec<Table>,
    links: Vec<Link>,
    now: Ticks,
}

fn range() -> SsidRange {
    SsidRange::new(Ssid::S1, Ssid::S4).expect("the lowest first")
}

impl Network {
    fn init(topology: Topology, costs: &[u32]) -> Self {
        let nodes: Vec<station::Id> =
            (0..topology.nodes).map(|node| id(&format!("DB{node}AAA-1"))).collect();
        let neighbors = |node: usize| {
            let ends = topology.links.iter().filter(move |ends| ends.contains(&node)).flatten();
            ends.filter(move |&&end| end != node).map(|&end| nodes[end])
        };
        let now = Ticks(0);
        let tables = (0..topology.nodes)
            .map(|node| Table::new(nodes[node].callsign(), range(), neighbors(node), now))
            .collect();
        let links = topology
            .links
            .iter()
            .zip(costs)
            .map(|(&ends, &cost)| Link {
                ends,
                cost: NonZeroU32::new(cost).expect("a cost is at least 1"),
                up: false,
                wire: Default::default(),
            })
            .collect();
        let mut network = Self { nodes, tables, links, now };
        for link in 0..topology.links.len() {
            network.restore(link);
        }
        network
    }

    fn take(&mut self, step: Step) {
        match step {
            Step::Tell(direction, permits) => self.tell(direction, permits),
            Step::Hear(direction) => self.hear(direction),
            Step::HoldEnds(node) => self.hold_ends(node),
            Step::Drop(link) => self.drop(link),
            Step::Restore(link) => self.restore(link),
        }
    }

    fn tell(&mut self, Direction { link, from }: Direction, permits: Permits) {
        let link = &mut self.links[link];
        let teller = &mut self.tables[link.ends[from]];
        let neighbor = self.nodes[link.ends[1 - from]];
        if !link.up {
            return;
        }
        let owed = teller.owed(neighbor, permits);
        if !owed.is_empty() {
            teller.sent(neighbor, &owed);
            link.wire[from].push_back(owed);
        }
    }

    fn hear(&mut self, Direction { link, from }: Direction) {
        let link = &mut self.links[link];
        if let Some(entries) = link.wire[from].pop_front() {
            let hearer = &mut self.tables[link.ends[1 - from]];
            hearer.announced(self.nodes[link.ends[from]], &entries);
        }
    }

    fn hold_ends(&mut self, node: usize) {
        self.now = self.now + LONGEST_HOLD;
        self.tables[node].tick(self.now);
    }

    fn drop(&mut self, link: usize) {
        let link = &mut self.links[link];
        if !link.up {
            return;
        }
        link.up = false;
        link.wire = Default::default();
        let [one, other] = link.ends;
        self.tables[one].forget(self.nodes[other]);
        self.tables[other].forget(self.nodes[one]);
    }

    fn restore(&mut self, link: usize) {
        let link = &mut self.links[link];
        if link.up {
            return;
        }
        link.up = true;
        let [one, other] = link.ends;
        for (node, neighbor) in [(one, other), (other, one)] {
            self.tables[node].hello(self.nodes[neighbor], range());
            self.tables[node].link_cost(self.nodes[neighbor], link.cost);
        }
    }

    fn quiet(&self) -> bool {
        let nothing_to_say = |node: usize, neighbor: usize| {
            let mut table = self.tables[node].clone();
            table.tick(self.now + LONGEST_HOLD);
            table.owed(self.nodes[neighbor], ALL).is_empty()
        };
        self.links.iter().all(|link| {
            let [one, other] = link.ends;
            let nothing_on_its_way = link.wire.iter().all(VecDeque::is_empty);
            nothing_on_its_way && nothing_to_say(one, other) && nothing_to_say(other, one)
        })
    }

    fn via(&self, node: usize, dest: usize) -> Option<usize> {
        let known = self.tables[node].resolve(self.nodes[dest].with_ssid(Ssid::S4))?;
        self.nodes.iter().position(|&address| address == known.route.via)
    }

    fn leads(&self, node: usize, dest: usize, hops: usize) -> bool {
        if node == dest {
            return true;
        }
        match self.via(node, dest) {
            Some(via) if hops > 0 => self.leads(via, dest, hops - 1),
            _ => false,
        }
    }

    fn joined_to(&self, dest: usize) -> BTreeSet<usize> {
        let mut reached = BTreeSet::from([dest]);
        for _ in &self.nodes {
            for link in self.links.iter().filter(|link| link.up) {
                if link.ends.iter().any(|end| reached.contains(end)) {
                    reached.extend(link.ends);
                }
            }
        }
        reached
    }

    fn type_ok(&self) {
        for table in &self.tables {
            for destination in table.destinations() {
                let cost = destination.route.cost.get();
                assert!(cost <= CEILING, "TypeOK: {} costs {cost}", destination.lowest);
            }
        }
    }

    fn routes_lead_there(&self) {
        let hops = self.nodes.len();
        for dest in 0..hops {
            for node in (0..hops).filter(|&node| self.via(node, dest).is_some()) {
                assert!(
                    self.leads(node, dest, hops),
                    "RoutesLeadThere: from {} to {}",
                    self.nodes[node],
                    self.nodes[dest]
                );
            }
        }
    }

    fn joined_have_routes(&self) {
        for dest in 0..self.nodes.len() {
            for node in self.joined_to(dest).into_iter().filter(|&node| node != dest) {
                assert!(
                    self.via(node, dest).is_some(),
                    "JoinedHaveRoutes: from {} to {}",
                    self.nodes[node],
                    self.nodes[dest]
                );
            }
        }
    }

    fn calls_go_to_a_neighbor(&self) {
        for (node, table) in self.tables.iter().enumerate() {
            for &dest in &self.nodes {
                let Some(known) = table.resolve(dest).filter(|known| !known.held_down) else {
                    continue;
                };
                let is_up = |link: &Link| {
                    let ends = link.ends.map(|end| self.nodes[end]);
                    link.up && ends.contains(&self.nodes[node]) && ends.contains(&known.route.via)
                };
                assert!(
                    self.links.iter().any(is_up),
                    "CallsGoToANeighbor: from {} to {dest}",
                    self.nodes[node]
                );
            }
        }
    }

    fn check_invariants(&self) {
        self.type_ok();
        self.calls_go_to_a_neighbor();
        if self.quiet() {
            self.routes_lead_there();
            self.joined_have_routes();
        }
    }

    fn settles(&mut self) {
        for _ in 0..ROUNDS_TO_SETTLE {
            if self.quiet() {
                return;
            }
            self.round();
            self.type_ok();
        }
        assert!(self.quiet(), "Settles: not at rest after {ROUNDS_TO_SETTLE} rounds");
    }

    fn round(&mut self) {
        let directions: Vec<Direction> = (0..self.links.len())
            .flat_map(|link| [0, 1].map(|from| Direction { link, from }))
            .collect();
        for &direction in &directions {
            self.tell(direction, ALL);
        }
        for &direction in &directions {
            while !self.links[direction.link].wire[direction.from].is_empty() {
                self.hear(direction);
            }
        }
        for node in 0..self.nodes.len() {
            self.hold_ends(node);
        }
    }
}

fn check_spec(topology: Topology, costs: &[u32], steps: &[Step]) {
    let mut network = Network::init(topology, costs);
    network.check_invariants();
    for &step in steps {
        network.take(step);
        network.check_invariants();
    }
    network.settles();
    network.check_invariants();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn the_nodes_of_flexnet_routes_cfg_keep_the_models_invariants_and_settle(
        costs in link_costs(FLEXNET_ROUTES_CFG),
        steps in prop::collection::vec(step(FLEXNET_ROUTES_CFG), 0..80),
    ) {
        check_spec(FLEXNET_ROUTES_CFG, &costs, &steps);
    }

    #[test]
    fn a_ring_of_five_keeps_the_models_invariants_and_settles(
        costs in link_costs(RING_OF_FIVE),
        steps in prop::collection::vec(step(RING_OF_FIVE), 0..80),
    ) {
        check_spec(RING_OF_FIVE, &costs, &steps);
    }

    #[test]
    fn two_triangles_and_a_tail_keep_the_models_invariants_and_settle(
        costs in link_costs(TWO_TRIANGLES_AND_A_TAIL),
        steps in prop::collection::vec(step(TWO_TRIANGLES_AND_A_TAIL), 0..80),
    ) {
        check_spec(TWO_TRIANGLES_AND_A_TAIL, &costs, &steps);
    }
}
