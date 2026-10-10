// SPDX-License-Identifier: MIT

use super::*;

const NODES: [&str; 3] = ["G1AAA", "G2BBB", "G3CCC"];
const USERS: [&str; 3] = ["K1AAA", "K2BBB", "K3CCC"];

enum Wire {
    Message(LinkMessage),
    Close,
}

struct Station {
    engine: Engine,
    links: Vec<mpsc::Receiver<Outbound>>,
    local: mpsc::Receiver<String>,
    user: UserId,
}

struct Network {
    stations: Vec<Station>,
    up: BTreeSet<(usize, usize)>,
    wires: BTreeMap<(usize, usize), VecDeque<Wire>>,
    closed: Vec<(usize, usize)>,
}

fn link(at: usize, to: usize) -> LinkId {
    LinkId(u32::try_from(if to < at { to } else { to - 1 }).unwrap())
}

fn station(at: usize) -> Station {
    let links = (0..NODES.len())
        .filter(|other| *other != at)
        .map(|other| LinkCfg { id: id(NODES[other]), alias: None })
        .collect();
    let mut engine = Engine::new(Config {
        enabled: true,
        node_id: id(NODES[at]),
        node_alias: None,
        welcome_msg: String::new(),
        links,
    });
    let links = (0..NODES.len() - 1).map(|_| mpsc::channel(1).1).collect();
    let (tx, local) = mpsc::channel(256);
    let (user, _) = engine.user_login(&id(USERS[at]), USERS[at], "", tx).unwrap();
    Station { engine, links, local, user }
}

impl Network {
    fn new() -> Self {
        Self {
            stations: (0..NODES.len()).map(station).collect(),
            up: BTreeSet::new(),
            wires: BTreeMap::new(),
            closed: Vec::new(),
        }
    }

    fn dial(&mut self, from: usize, to: usize) {
        assert!(self.stations[from].engine.may_dial(link(from, to)));
        self.up.insert((from, to));
        self.up.insert((to, from));
        let (answered, rx) = mpsc::channel(256);
        self.stations[to].links[link(to, from).0 as usize] = rx;
        self.stations[to].engine.link_answered(link(to, from), answered);
        let (connected, rx) = mpsc::channel(256);
        self.stations[from].links[link(from, to).0 as usize] = rx;
        self.stations[from].engine.link_connected(link(from, to), connected);
    }

    fn collect(&mut self) -> bool {
        let mut any = false;
        for at in 0..NODES.len() {
            for to in (0..NODES.len()).filter(|to| *to != at) {
                let sent = drain(&mut self.stations[at].links[link(at, to).0 as usize]);
                for outbound in sent {
                    any = true;
                    match outbound {
                        Outbound::Message(msg) if self.up.contains(&(at, to)) => {
                            self.wires.entry((at, to)).or_default().push_back(Wire::Message(msg));
                        }
                        Outbound::Message(_) | Outbound::Linked => {}
                        Outbound::Close(_) => {
                            self.closed.push((at, to));
                            self.hang_up(at, to);
                        }
                    }
                }
            }
        }
        any
    }

    fn hang_up(&mut self, at: usize, to: usize) {
        if !self.up.remove(&(at, to)) {
            return;
        }
        self.wires.remove(&(to, at));
        self.wires.entry((at, to)).or_default().push_back(Wire::Close);
        self.stations[at].engine.link_disconnected(link(at, to));
    }

    fn deliver(&mut self) -> bool {
        let mut any = false;
        let directions: Vec<(usize, usize)> = self.wires.keys().copied().collect();
        for (from, to) in directions {
            let Some(wire) = self.wires.get_mut(&(from, to)).and_then(VecDeque::pop_front) else {
                continue;
            };
            any = true;
            match wire {
                Wire::Message(msg) if self.up.contains(&(to, from)) => {
                    self.stations[to].engine.link_message_received(link(to, from), msg);
                }
                Wire::Message(_) => {}
                Wire::Close => self.hang_up(to, from),
            }
            self.collect();
        }
        any
    }

    fn run(&mut self) {
        for _ in 0..10_000 {
            if !(self.collect() | self.deliver()) {
                return;
            }
        }
        panic!("frames still circulating: closed {:?}, linked {:?}", self.closed, self.linked());
    }

    fn settle(&mut self) {
        for _ in 0..NODES.len() * 2 {
            self.run();
            let Some((at, to)) = self.redial() else { return };
            self.dial(at, to);
        }
        panic!("links still changing: closed {:?}, linked {:?}", self.closed, self.linked());
    }

    fn redial(&mut self) -> Option<(usize, usize)> {
        let ends: Vec<(usize, usize)> = (0..NODES.len())
            .flat_map(|at| (0..NODES.len()).filter(move |to| *to != at).map(move |to| (at, to)))
            .filter(|end| !self.up.contains(end))
            .collect();
        let (waited, soon): (Vec<_>, Vec<_>) =
            ends.into_iter().partition(|end| self.closed.contains(end));
        soon.into_iter()
            .chain(waited)
            .find(|&(at, to)| self.stations[at].engine.may_dial(link(at, to)))
    }

    fn linked(&self) -> Vec<(usize, usize)> {
        self.up.iter().copied().filter(|(at, to)| at < to).collect()
    }

    fn knows(&self, at: usize) -> (Vec<station::Id>, Vec<(station::Id, station::Id, Topic)>) {
        let engine = &self.stations[at].engine;
        (
            engine.nodes.keys().cloned().collect(),
            engine.users.values().map(|user| (user.id, user.node, user.topic.clone())).collect(),
        )
    }
}

fn heard(network: Network) -> Network {
    let mut network = network;
    for station in &mut network.stations {
        drain(&mut station.local);
    }
    network
}

fn at_once() -> Network {
    let mut network = Network::new();
    network.dial(0, 1);
    network.dial(1, 2);
    network.dial(2, 0);
    network.settle();
    heard(network)
}

fn in_the_window() -> Network {
    let mut network = Network::new();
    network.dial(0, 1);
    network.run();
    network.dial(1, 2);
    network.dial(2, 0);
    network.settle();
    heard(network)
}

#[test]
fn three_links_up_at_once_close_only_the_later_link_at_each_node() {
    let network = at_once();

    assert_eq!(network.closed, vec![(0, 2), (1, 2), (2, 1)]);
    assert_eq!(network.linked(), vec![(0, 1), (0, 2)]);
}

#[test]
fn two_links_up_in_the_window_close_the_later_links_and_leave_a_tree() {
    let network = in_the_window();

    assert_eq!(network.closed, vec![(0, 2), (1, 2), (2, 1)]);
    assert_eq!(network.linked(), vec![(0, 1), (0, 2)]);
}

fn presence_agrees(network: &Network) {
    for (at, node) in NODES.iter().enumerate() {
        let nodes = (0..NODES.len()).filter(|other| *other != at).map(|other| id(NODES[other]));
        let users = (0..NODES.len()).map(|u| (id(USERS[u]), id(NODES[u]), Topic::default()));
        assert_eq!(network.knows(at), (nodes.collect(), users.collect()), "at {node}");
    }
}

#[test]
fn presence_agrees_once_the_loop_is_broken() {
    presence_agrees(&at_once());
    presence_agrees(&in_the_window());
}

fn everyone_hears_everyone(mut network: Network) {
    for (speaker, said) in USERS.iter().enumerate() {
        let user = network.stations[speaker].user;
        network.stations[speaker].engine.user_input(user, "hello");
        network.settle();
        drain(&mut network.stations[speaker].local);
        for listener in (0..NODES.len()).filter(|listener| *listener != speaker) {
            assert_eq!(
                drain(&mut network.stations[listener].local),
                vec![format!("{said}: hello\n")],
                "{} hearing {said}",
                USERS[listener]
            );
        }
    }
}

#[test]
fn a_message_reaches_every_user_in_its_topic_once_the_loop_is_broken() {
    everyone_hears_everyone(at_once());
    everyone_hears_everyone(in_the_window());
}

fn lose(network: &mut Network, at: usize, to: usize) {
    network.hang_up(at, to);
    network.settle();
}

#[test]
fn presence_agrees_once_a_link_of_the_tree_is_lost_and_dialed_again() {
    for (at, to) in [(0, 1), (0, 2), (1, 0), (2, 0)] {
        let mut network = at_once();
        lose(&mut network, at, to);
        presence_agrees(&network);
        let mut network = in_the_window();
        lose(&mut network, at, to);
        presence_agrees(&network);
    }
}
