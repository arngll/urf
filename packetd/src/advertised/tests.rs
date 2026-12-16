// SPDX-License-Identifier: ISC

use super::*;
use urf::types::station::testing::id;

fn alias(text: &str) -> Alias {
    Alias::new(text).unwrap()
}

fn quality(q: u8) -> Quality {
    Quality::new(q).unwrap()
}

fn chat(text: &str, q: u8) -> Advertisement {
    Advertisement { station: id("N7LEM-2"), aliases: vec![(alias(text), quality(q))] }
}

#[test]
fn a_listener_holding_an_advertisement_advertises_each_alias() {
    let mut advertised = Advertised::default();
    let both = Advertisement {
        station: id("N7LEM-2"),
        aliases: vec![(alias("LEMCHT"), quality(255)), (alias("CHAT"), quality(200))],
    };
    assert_eq!(
        advertised.hold(listener::Id(1), both),
        vec![
            Change::Advertise(id("N7LEM-2"), alias("LEMCHT"), quality(255)),
            Change::Advertise(id("N7LEM-2"), alias("CHAT"), quality(200)),
        ]
    );
}

fn withdrawn(text: &str) -> Change {
    Change::Withdraw(id("N7LEM-2"), alias(text))
}

fn told(text: &str, q: u8) -> Change {
    Change::Advertise(id("N7LEM-2"), alias(text), quality(q))
}

#[test]
fn a_listener_released_withdraws_each_alias_that_no_other_holds() {
    let mut advertised = Advertised::default();
    let both = Advertisement {
        station: id("N7LEM-2"),
        aliases: vec![(alias("LEMCHT"), quality(255)), (alias("CHAT"), quality(200))],
    };
    advertised.hold(listener::Id(1), both);
    advertised.hold(listener::Id(2), chat("CHAT", 200));
    advertised.hold(listener::Id(3), chat("LEMBBS", 200));
    assert_eq!(advertised.release(listener::Id(1), None), [withdrawn("LEMCHT"), told("CHAT", 200)]);
    assert_eq!(advertised.release(listener::Id(3), None), [withdrawn("LEMBBS")]);
    assert_eq!(advertised.release(listener::Id(2), None), [withdrawn("CHAT")]);
}

#[test]
fn an_alias_still_held_is_advertised_at_the_quality_of_its_latest_holder() {
    let mut advertised = Advertised::default();
    advertised.hold(listener::Id(1), chat("CHAT", 150));
    advertised.hold(listener::Id(2), chat("CHAT", 180));
    advertised.hold(listener::Id(3), chat("CHAT", 200));
    assert_eq!(advertised.release(listener::Id(3), None), [told("CHAT", 180)]);
    assert_eq!(advertised.release(listener::Id(2), None), [told("CHAT", 150)]);
    assert_eq!(advertised.release(listener::Id(1), None), [withdrawn("CHAT")]);
}

#[test]
fn a_listener_that_holds_nothing_released_changes_nothing() {
    let mut advertised = Advertised::default();
    advertised.hold(listener::Id(1), chat("LEMCHT", 255));
    assert_eq!(advertised.release(listener::Id(2), None), []);
}

#[test]
fn the_nodes_own_alias_is_advertised_for_no_listener() {
    let mut advertised = Advertised::default();
    advertised.hold(listener::Id(1), chat("LEMCHT", 255));
    advertised.hold(listener::Id(2), chat("CHAT", 200));
    let (cht, chat) = (told("LEMCHT", 255), told("CHAT", 200));
    assert_eq!(advertised.everything(Some(alias("LEMCHT"))), [chat]);
    assert_eq!(advertised.everything(Some(alias("OZARK"))), [cht, chat]);
    assert_eq!(advertised.everything(None), [cht, chat]);
    assert_eq!(advertised.release(listener::Id(1), Some(alias("LEMCHT"))), []);
}
