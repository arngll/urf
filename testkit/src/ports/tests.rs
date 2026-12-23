// SPDX-License-Identifier: ISC

use super::*;

#[test]
fn the_ports_are_distinct_and_outside_the_ephemeral_range() {
    let ports = free_ports::<4>();
    let mut seen = ports.to_vec();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), 4, "{ports:?}");
    assert!(ports.iter().all(|p| (20_000..32_768).contains(p)), "{ports:?}");
}

fn start() -> u32 {
    std::process::id() % ((AFTER - FIRST) / SLICE) * SLICE
}

#[test]
fn a_port_this_process_holds_cannot_be_held_again_until_it_is_let_go() {
    let port = u16::try_from(FIRST + start() + 20).unwrap();
    let first = hold(port);
    assert!(first.is_some());
    assert!(hold(port).is_none());
    drop(first);
    assert!(hold(port).is_some());
}

#[test]
fn the_walk_steps_over_a_port_another_walk_holds() {
    let from = start() + 24;
    let taken = u16::try_from(FIRST + from).unwrap();
    let _held = hold(taken).unwrap();
    let next = AtomicU32::new(from);
    let ports = free_ports_walking::<1>(&next);
    assert_eq!(ports, [taken + 1]);
    assert!(hold(taken + 1).is_none(), "the walk holds what it named");
}

#[test]
fn a_walk_that_starts_at_the_end_of_the_range_names_a_registered_port() {
    let next = AtomicU32::new(AFTER - FIRST - 1);
    let [port] = free_ports_walking(&next);
    assert!((20_000..32_768).contains(&port), "{port}");
}
