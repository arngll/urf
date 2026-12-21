// SPDX-License-Identifier: ISC

use super::*;

fn x121(s: &str) -> Address {
    Address::parse_str(s).unwrap()
}

fn mask(digits: u8) -> Mask {
    Mask::new(digits).unwrap()
}

#[test]
fn a_mask_is_at_most_the_ten_digits_an_address_has() {
    assert_eq!(Mask::new(10).map(Mask::digits), Some(10));
    assert_eq!(Mask::new(0).map(Mask::digits), Some(0));
    assert_eq!(Mask::new(11), None);
}

#[test]
fn the_longest_prefix_wins_and_neighbors_come_in_the_order_given() {
    let mut routes: Routes<&str> = Routes::default();
    routes.add(x121("2080000000"), mask(4), "VK2DOT", Workarounds::empty());
    routes.add(x121("2080930000"), mask(6), "VK3XX", Workarounds::empty());
    routes.add(x121("2080930000"), mask(6), "VK4YY", Workarounds::empty());
    routes.add(x121("0000000000"), mask(0), "GATE", Workarounds::empty());
    assert_eq!(
        routes.neighbors_for(&x121("2080931214")).collect::<Vec<_>>(),
        vec![&"VK3XX", &"VK4YY", &"VK2DOT", &"GATE"]
    );
    assert_eq!(
        routes.neighbors_for(&x121("2080123456")).collect::<Vec<_>>(),
        vec![&"VK2DOT", &"GATE"]
    );
    assert_eq!(routes.neighbors_for(&x121("3020123456")).collect::<Vec<_>>(), vec![&"GATE"]);
    assert_eq!(routes.iter().map(|r| r.mask).collect::<Vec<_>>(), vec![mask(6), mask(4), mask(0)]);
}

#[test]
fn a_neighbor_given_twice_for_one_route_is_there_once() {
    let mut routes: Routes<&str> = Routes::default();
    routes.add(x121("2080000000"), mask(4), "VK2DOT", Workarounds::empty());
    routes.add(x121("2080999999"), mask(4), "VK2DOT", Workarounds::empty());
    assert_eq!(routes.iter().count(), 1);
    assert_eq!(routes.neighbors_for(&x121("2080000001")).collect::<Vec<_>>(), vec![&"VK2DOT"]);
}

#[test]
fn an_address_has_the_workarounds_of_the_longest_prefix_that_matches_it_alone() {
    let mut routes: Routes<&str> = Routes::default();
    routes.add(x121("2080000000"), mask(4), "VK2DOT", Workarounds::NO_INTERRUPTS);
    routes.add(x121("2080930000"), mask(6), "VK3XX", Workarounds::LONG_DATA_PACKETS);
    routes.add(x121("2080940000"), mask(6), "VK4YY", Workarounds::empty());
    let of = |address| routes.workarounds_for(&x121(address));
    assert_eq!(of("2080931214"), Workarounds::LONG_DATA_PACKETS);
    assert_eq!(of("2080941214"), Workarounds::empty());
    assert_eq!(of("2080123456"), Workarounds::NO_INTERRUPTS);
    assert_eq!(of("3020123456"), Workarounds::empty());
}

#[test]
fn routes_for_one_prefix_unite_their_workarounds() {
    let mut routes: Routes<&str> = Routes::default();
    routes.add(x121("2080930000"), mask(6), "VK3XX", Workarounds::LONG_DATA_PACKETS);
    routes.add(x121("2080939999"), mask(6), "VK4YY", Workarounds::MESSAGE_PER_PACKET);
    assert_eq!(
        routes.workarounds_for(&x121("2080931214")),
        Workarounds::LONG_DATA_PACKETS | Workarounds::MESSAGE_PER_PACKET
    );
}

#[test]
fn a_route_of_mask_0_gives_its_workarounds_to_every_address_no_longer_prefix_matches() {
    let mut routes: Routes<&str> = Routes::default();
    routes.add(x121("0000000000"), mask(0), "GATE", Workarounds::RESEND_AFTER_RESET);
    routes.add(x121("2080000000"), mask(4), "VK2DOT", Workarounds::empty());
    assert_eq!(routes.workarounds_for(&x121("3020123456")), Workarounds::RESEND_AFTER_RESET);
    assert_eq!(routes.workarounds_for(&x121("2080123456")), Workarounds::empty());
}
