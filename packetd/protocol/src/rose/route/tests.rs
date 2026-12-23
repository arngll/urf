// SPDX-License-Identifier: ISC

use super::*;

fn x121(s: &str) -> Address {
    Address::parse_str(s).unwrap()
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
