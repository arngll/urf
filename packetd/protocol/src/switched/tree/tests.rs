// SPDX-License-Identifier: ISC

use std::time::Duration;

use proptest::prelude::*;
use urf::arngll::Address;
use urf::port;

use super::Standing::{Blocked, Open, TakesPart};
use super::*;
use crate::arngll::hello::HelloTime;
use crate::tests::strategy;

const A: port::Num = port::Num::new(1).unwrap();
const B: port::Num = port::Num::new(2).unwrap();
const C: port::Num = port::Num::new(3).unwrap();

const HELLO_TIMES_TO_TAKE_PART: usize = 6;

fn seconds(seconds: u64) -> HelloTime {
    HelloTime::of(Duration::from_secs(seconds)).unwrap()
}

fn switch(address: &str) -> Identity {
    Identity { priority: 128, address: Address::parse(address).unwrap() }
}

fn tree(address: &str, ports: &[port::Num]) -> Tree {
    Tree::new(switch(address), seconds(60), ports.iter().copied())
}

fn hello(root: &str, switches_to_root: u8, sender: &str, port: u16) -> Heard {
    Heard {
        hello: Hello {
            root: switch(root),
            switches_to_root,
            priority: 128,
            port,
            hello_time: seconds(60),
        },
        sender: Address::parse(sender).unwrap(),
    }
}

fn said_by(tree: &Tree, sender: &str, port: port::Num) -> Heard {
    Heard { hello: tree.hello(port), sender: Address::parse(sender).unwrap() }
}

fn every_hello_went_out(_: port::Num) -> bool {
    true
}

fn hello_times(tree: &mut Tree, count: usize) {
    for _ in 0..count {
        tree.hello_time_ended(every_hello_went_out);
    }
}

struct Switches(Vec<(&'static str, Tree)>);

impl Switches {
    fn in_a_triangle() -> Self {
        Self(vec![
            ("K1AAA", tree("K1AAA", &[A, B])),
            ("K2BBB", tree("K2BBB", &[B, C])),
            ("K3CCC", tree("K3CCC", &[A, C])),
        ])
    }

    fn hello_times(&mut self, count: usize) {
        for _ in 0..count {
            self.hello_time();
        }
    }

    fn hello_time(&mut self) {
        for sender in 0..self.0.len() {
            for port in [A, B, C] {
                let (address, tree) = &self.0[sender];
                if !tree.standings().contains_key(&port) {
                    continue;
                }
                let said = said_by(tree, address, port);
                for (other, tree) in &mut self.0 {
                    if *other != said.sender.to_string() {
                        tree.hear(said.clone(), port);
                    }
                }
            }
        }
        for (_, tree) in &mut self.0 {
            tree.hello_time_ended(every_hello_went_out);
        }
    }

    fn stop(&mut self, address: &str) {
        self.0.retain(|(other, _)| *other != address);
    }

    fn tree(&self, address: &str) -> &Tree {
        &self.0.iter().find(|(other, _)| *other == address).unwrap().1
    }

    fn standings(&self, address: &str) -> Vec<(port::Num, Standing)> {
        self.tree(address).standings().into_iter().collect()
    }
}

#[test]
fn in_a_triangle_the_port_of_switch_3_on_channel_c_alone_does_not_take_part() {
    let mut switches = Switches::in_a_triangle();
    switches.hello_times(HELLO_TIMES_TO_TAKE_PART - 1);
    assert_eq!(switches.standings("K1AAA"), [(A, Open), (B, Open)]);
    assert_eq!(switches.standings("K2BBB"), [(B, Open), (C, Open)]);
    assert_eq!(switches.standings("K3CCC"), [(A, Open), (C, Blocked)]);

    switches.hello_time();
    assert_eq!(switches.standings("K1AAA"), [(A, TakesPart), (B, TakesPart)]);
    assert_eq!(switches.standings("K2BBB"), [(B, TakesPart), (C, TakesPart)]);
    assert_eq!(switches.standings("K3CCC"), [(A, TakesPart), (C, Blocked)]);

    assert_eq!(switches.tree("K1AAA").root_port(), None);
    assert_eq!(switches.tree("K2BBB").root_port(), Some(B));
    assert_eq!(switches.tree("K3CCC").root_port(), Some(A));
}

#[test]
fn when_a_switch_stops_the_blocked_port_opens_and_takes_part_after_the_wait() {
    let mut switches = Switches::in_a_triangle();
    switches.hello_times(HELLO_TIMES_TO_TAKE_PART);
    switches.stop("K2BBB");
    switches.hello_times(2);
    assert_eq!(switches.standings("K3CCC"), [(A, TakesPart), (C, Blocked)]);
    switches.hello_time();
    assert_eq!(switches.standings("K3CCC"), [(A, TakesPart), (C, Open)]);
    switches.hello_times(4);
    assert_eq!(switches.standings("K3CCC"), [(A, TakesPart), (C, Open)]);
    switches.hello_time();
    assert_eq!(switches.standings("K3CCC"), [(A, TakesPart), (C, TakesPart)]);
}

#[test]
fn when_the_root_stops_the_others_count_to_the_ceiling_and_agree_on_the_next_root() {
    let mut switches = Switches::in_a_triangle();
    switches.hello_times(HELLO_TIMES_TO_TAKE_PART);
    switches.stop("K1AAA");

    let mut said = Vec::new();
    for _ in 0..6 {
        switches.hello_time();
        let hello = switches.tree("K2BBB").hello(C);
        assert_eq!(hello.root, switch("K1AAA"));
        said.push(hello.switches_to_root);
    }
    assert_eq!(said, [1, 1, 2, 4, 6, 8]);

    switches.hello_time();
    assert_eq!(switches.tree("K2BBB").root(), switch("K2BBB"));
    switches.hello_time();
    assert_eq!(switches.tree("K3CCC").root(), switch("K2BBB"));
    assert_eq!(switches.tree("K3CCC").root_port(), Some(C));
    assert_eq!(switches.tree("K3CCC").hello(A).switches_to_root, 1);
}

#[test]
fn a_switch_that_hears_nobody_is_the_root_and_serves_every_channel() {
    let mut tree = tree("K5EEE", &[A, B]);
    assert_eq!(tree.root(), switch("K5EEE"));
    assert_eq!(tree.root_port(), None);
    assert_eq!(tree.hello(B), hello("K5EEE", 0, "K5EEE", 2).hello);
    assert_eq!(tree.standings(), [(A, Open), (B, Open)].into());
    hello_times(&mut tree, 5);
    assert_eq!(tree.standings(), [(A, Open), (B, Open)].into());
    hello_times(&mut tree, 1);
    assert_eq!(tree.standings(), [(A, TakesPart), (B, TakesPart)].into());
}

#[test]
fn a_better_hello_blocks_a_port_at_once_and_the_port_waits_again_when_it_opens() {
    let mut tree = tree("K5EEE", &[A, B]);
    hello_times(&mut tree, 6);
    tree.hear(hello("K1AAA", 0, "K1AAA", 1), A);
    tree.hear(hello("K1AAA", 0, "K1AAA", 2), B);
    assert_eq!(tree.root_port(), Some(A));
    assert_eq!(tree.standings(), [(A, TakesPart), (B, Blocked)].into());

    let mut standings_of_b = Vec::new();
    for _ in 0..9 {
        tree.hear(hello("K1AAA", 0, "K1AAA", 1), A);
        tree.hello_time_ended(every_hello_went_out);
        standings_of_b.push(tree.standings()[&B]);
    }
    assert_eq!(
        standings_of_b,
        [Blocked, Blocked, Blocked, Open, Open, Open, Open, Open, TakesPart]
    );
}

#[test]
fn a_port_forgets_its_hello_after_three_silent_hello_times_and_not_after_two() {
    let mut tree = tree("K5EEE", &[A, B]);
    tree.hear(hello("K1AAA", 0, "K1AAA", 1), A);
    hello_times(&mut tree, 1);
    hello_times(&mut tree, 2);
    assert_eq!(tree.root(), switch("K1AAA"));
    hello_times(&mut tree, 1);
    assert_eq!(tree.root(), switch("K5EEE"));
}

#[test]
fn a_port_forgets_the_hello_of_a_silent_switch_though_another_is_heard_there() {
    let mut tree = tree("K5EEE", &[A, B]);
    tree.hear(hello("K1AAA", 0, "K1AAA", 1), A);
    for _ in 0..4 {
        tree.hear(hello("K2BBB", 0, "K2BBB", 1), A);
        assert_eq!(tree.root(), switch("K1AAA"));
        tree.hello_time_ended(every_hello_went_out);
    }
    assert_eq!(tree.root(), switch("K5EEE"));
    tree.hear(hello("K2BBB", 0, "K2BBB", 1), A);
    assert_eq!(tree.root(), switch("K2BBB"));
}

#[test]
fn a_port_keeps_a_worse_hello_only_from_the_port_and_switch_whose_hello_it_keeps() {
    let mut tree = tree("K5EEE", &[A, B]);
    tree.hear(hello("K1AAA", 1, "K2BBB", 7), A);
    tree.hear(hello("K3CCC", 0, "K3CCC", 7), A);
    assert_eq!(tree.root(), switch("K1AAA"));
    tree.hear(hello("K2BBB", 0, "K2BBB", 8), A);
    assert_eq!(tree.root(), switch("K1AAA"));
    tree.hear(hello("K2BBB", 0, "K2BBB", 7), A);
    assert_eq!(tree.root(), switch("K2BBB"));
}

#[test]
fn a_hello_at_the_ceiling_is_kept_and_not_believed() {
    let mut tree = tree("K5EEE", &[A, B]);
    tree.hear(hello("K1AAA", 7, "K2BBB", 1), A);
    assert_eq!(tree.root(), switch("K1AAA"));
    assert_eq!(tree.hello(B).switches_to_root, 8);

    tree.hear(hello("K1AAA", 8, "K2BBB", 1), A);
    assert_eq!(tree.root(), switch("K5EEE"));
    assert_eq!(tree.hello(B).switches_to_root, 0);
    assert_eq!(tree.standings()[&A], Blocked);
}

#[test]
fn hellos_are_compared_by_root_then_count_then_sender_then_port() {
    let ordered = [
        hello("K1AAA", 3, "K4DDD", 4),
        hello("K2BBB", 1, "K4DDD", 4),
        hello("K2BBB", 2, "K3CCC", 4),
        hello("K2BBB", 2, "K4DDD", 1),
        hello("K2BBB", 2, "K4DDD", 2),
    ];
    for pair in ordered.windows(2) {
        assert!(pair[0].is_better_than(&pair[1]), "{pair:?}");
        assert!(!pair[1].is_better_than(&pair[0]), "{pair:?}");
    }
}

#[test]
fn a_lower_priority_makes_a_better_root_and_a_better_sender_than_a_lesser_address() {
    let mut preferred = hello("K9III", 0, "K9III", 1);
    preferred.hello.root.priority = 1;
    preferred.hello.priority = 1;
    assert!(preferred.is_better_than(&hello("K1AAA", 0, "K1AAA", 1)));

    let mut sender = hello("K1AAA", 1, "K9III", 1);
    sender.hello.priority = 1;
    assert!(sender.is_better_than(&hello("K1AAA", 1, "K2BBB", 1)));
}

#[test]
fn of_two_ports_that_keep_the_same_hello_the_lesser_is_the_root_port() {
    let mut tree = tree("K5EEE", &[A, B]);
    tree.hear(hello("K1AAA", 0, "K1AAA", 1), B);
    tree.hear(hello("K1AAA", 0, "K1AAA", 1), A);
    assert_eq!(tree.root_port(), Some(A));
    assert_eq!(tree.standings(), [(A, Open), (B, Blocked)].into());
}

#[test]
fn a_switch_that_hears_its_own_hello_blocks_the_port_with_the_greater_number() {
    let mut tree = tree("K5EEE", &[A, B]);
    let (on_a, on_b) = (said_by(&tree, "K5EEE", A), said_by(&tree, "K5EEE", B));
    tree.hear(on_a, B);
    tree.hear(on_b, A);
    assert_eq!(tree.standings(), [(A, Open), (B, Blocked)].into());
}

#[test]
fn a_port_that_hears_the_hello_it_sent_is_blocked() {
    let mut tree = tree("K5EEE", &[A, B]);
    let on_a = said_by(&tree, "K5EEE", A);
    tree.hear(on_a, A);
    assert_eq!(tree.standings(), [(A, Blocked), (B, Open)].into());
}

#[test]
fn a_port_whose_hello_did_not_go_out_three_times_in_a_row_starts_its_wait_over() {
    let mut tree = tree("K5EEE", &[A, B]);
    hello_times(&mut tree, 6);
    for _ in 0..2 {
        tree.hello_time_ended(|port| port == A);
    }
    assert_eq!(tree.standings(), [(A, TakesPart), (B, TakesPart)].into());
    hello_times(&mut tree, 1);
    for _ in 0..2 {
        tree.hello_time_ended(|port| port == A);
    }
    assert_eq!(tree.standings(), [(A, TakesPart), (B, TakesPart)].into());

    for _ in 0..7 {
        tree.hello_time_ended(|port| port == A);
        assert_eq!(tree.standings(), [(A, TakesPart), (B, Open)].into());
    }
    hello_times(&mut tree, 5);
    assert_eq!(tree.standings(), [(A, TakesPart), (B, Open)].into());
    hello_times(&mut tree, 1);
    assert_eq!(tree.standings(), [(A, TakesPart), (B, TakesPart)].into());
}

#[test]
fn the_hello_time_is_the_roots_and_the_switchs_own_while_it_is_the_root() {
    let mut tree = tree("K5EEE", &[A, B]);
    assert_eq!(tree.hello_time(), seconds(60));

    let mut from_the_root = hello("K1AAA", 0, "K1AAA", 1);
    from_the_root.hello.hello_time = seconds(90);
    tree.hear(from_the_root, A);
    assert_eq!(tree.hello_time(), seconds(90));
    assert_eq!(tree.hello(B).hello_time, seconds(90));

    hello_times(&mut tree, 4);
    assert_eq!(tree.hello_time(), seconds(60));
}

#[derive(Debug, Clone)]
enum Event {
    Heard(port::Num, Heard),
    HelloTimeEnded { went_out_on_a: bool, went_out_on_b: bool },
}

fn event() -> impl Strategy<Value = Event> {
    let on = prop_oneof![Just(A), Just(B)];
    let call = || prop_oneof![Just("K1AAA"), Just("K5EEE"), Just("K9III")];
    let heard = (on, call(), 0u8..10, call(), 1u16..4).prop_map(
        |(on, root, switches_to_root, sender, port)| {
            Event::Heard(on, hello(root, switches_to_root, sender, port))
        },
    );
    let ended = (prop::bool::weighted(0.8), prop::bool::weighted(0.8)).prop_map(
        |(went_out_on_a, went_out_on_b)| Event::HelloTimeEnded { went_out_on_a, went_out_on_b },
    );
    prop_oneof![1 => heard, 4 => ended]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn a_port_that_takes_part_has_been_open_for_the_whole_wait(
        events in prop::collection::vec(event(), 0..80),
    ) {
        let mut tree = tree("K5EEE", &[A, B]);
        let mut open_for = std::collections::BTreeMap::from([(A, 0), (B, 0)]);
        for event in events {
            match event {
                Event::Heard(on, heard) => tree.hear(heard, on),
                Event::HelloTimeEnded { went_out_on_a, went_out_on_b } => {
                    tree.hello_time_ended(|port| if port == A { went_out_on_a } else { went_out_on_b });
                    for ended in open_for.values_mut() {
                        *ended += 1;
                    }
                }
            }
            for (port, standing) in tree.standings() {
                match standing {
                    Blocked => {
                        open_for.insert(port, 0);
                    }
                    Open => {}
                    TakesPart => prop_assert!(open_for[&port] >= HELLO_TIMES_TO_TAKE_PART),
                }
            }
        }
    }
}
