// SPDX-License-Identifier: ISC

use proptest::prelude::*;
use urf::rose::testing::rose_address;

use super::*;
use crate::tests::strategy;

fn x121(s: &str) -> Address {
    s.parse().unwrap()
}

#[test]
fn the_longest_prefix_wins_and_neighbors_come_in_the_order_given() {
    let mut routes: Routes<&str> = Routes::default();
    routes.add(x121("2080000000").prefix(4), "VK2DOT");
    routes.add(x121("2080930000").prefix(6), "VK3XX");
    routes.add(x121("2080930000").prefix(6), "VK4YY");
    routes.add(x121("0000000000").prefix(0), "GATE");
    assert_eq!(
        routes.neighbors_for(&x121("2080931214")).collect::<Vec<_>>(),
        vec![&"VK3XX", &"VK4YY", &"VK2DOT", &"GATE"]
    );
    assert_eq!(
        routes.neighbors_for(&x121("2080123456")).collect::<Vec<_>>(),
        vec![&"VK2DOT", &"GATE"]
    );
    assert_eq!(routes.neighbors_for(&x121("3020123456")).collect::<Vec<_>>(), vec![&"GATE"]);
    assert_eq!(routes.iter().map(|r| r.prefix.digits()).collect::<Vec<_>>(), vec![6, 4, 0]);
}

#[test]
fn a_neighbor_given_twice_for_one_route_is_there_once() {
    let mut routes: Routes<&str> = Routes::default();
    routes.add(x121("2080000000").prefix(4), "VK2DOT");
    routes.add(x121("2080999999").prefix(4), "VK2DOT");
    assert_eq!(routes.iter().count(), 1);
    assert_eq!(routes.neighbors_for(&x121("2080000001")).collect::<Vec<_>>(), vec![&"VK2DOT"]);
}

type Entry = (Address, u32, u8);

fn entries_near(address: Address) -> impl Strategy<Value = Vec<Entry>> {
    let near = prop_oneof![3 => Just(address), 1 => rose_address()];
    prop::collection::vec((near, 0u32..=10, 0u8..6), 0..16)
}

fn matches(prefix: &Address, digits: u32, address: &Address) -> bool {
    let counted = usize::try_from(digits).unwrap();
    prefix.digits()[..counted] == address.digits()[..counted]
}

fn neighbors_by_scan(entries: &[Entry], address: &Address) -> Vec<u8> {
    let mut found = Vec::new();
    for length in (0..=10).rev() {
        let mut of_this_length = Vec::new();
        for (prefix, digits, neighbor) in entries {
            if *digits == length
                && matches(prefix, *digits, address)
                && !of_this_length.contains(neighbor)
            {
                of_this_length.push(*neighbor);
            }
        }
        found.extend(of_this_length);
    }
    found
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn neighbors_come_longest_prefix_first_and_then_in_the_order_given(
        (address, entries) in rose_address().prop_flat_map(|address| {
            (Just(address), entries_near(address))
        }),
    ) {
        let mut routes = Routes::default();
        for (prefix, digits, neighbor) in &entries {
            routes.add(prefix.prefix(*digits), *neighbor);
        }
        let found: Vec<u8> = routes.neighbors_for(&address).copied().collect();
        prop_assert_eq!(found, neighbors_by_scan(&entries, &address));
    }
}
