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

fn withdrawn(text: &str) -> Change {
    Change::Withdraw(id("N7LEM-2"), alias(text))
}

fn told(text: &str, q: u8) -> Change {
    Change::Advertise(id("N7LEM-2"), alias(text), quality(q))
}

fn listening(held: impl IntoIterator<Item = (u64, Advertisement)>) -> Advertised {
    let mut advertised = Advertised::default();
    for (listener, advertisement) in held {
        advertised.hold(listener::Id(listener), advertisement);
        advertised.listen(listener::Id(listener), None);
    }
    advertised
}

fn both() -> Advertisement {
    Advertisement {
        station: id("N7LEM-2"),
        aliases: vec![(alias("LEMCHT"), quality(255)), (alias("CHAT"), quality(200))],
    }
}

#[test]
fn an_advertisement_is_made_once_its_listener_listens_and_reserves_its_aliases_before() {
    let mut advertised = Advertised::default();
    advertised.hold(listener::Id(1), both());
    assert_eq!(advertised.everything(None), []);
    let elsewhere = Advertisement { station: id("N7LEM-3"), ..chat("CHAT", 200) };
    assert!(advertised.taken_by_another(&elsewhere));
    let (cht, chat) = (told("LEMCHT", 255), told("CHAT", 200));
    assert_eq!(advertised.listen(listener::Id(1), None), [cht, chat]);
    assert_eq!(advertised.everything(None), [cht, chat]);
}

#[test]
fn a_listener_released_withdraws_each_alias_that_no_other_listening_names() {
    let mut advertised = listening([(1, both()), (2, chat("CHAT", 200)), (3, chat("LEMBBS", 200))]);
    advertised.hold(listener::Id(4), chat("LEMBBS", 150));
    assert_eq!(advertised.release(listener::Id(1), None), [withdrawn("LEMCHT"), told("CHAT", 200)]);
    assert_eq!(advertised.release(listener::Id(3), None), [withdrawn("LEMBBS")]);
    assert_eq!(advertised.release(listener::Id(2), None), [withdrawn("CHAT")]);
    assert_eq!(advertised.release(listener::Id(4), None), []);
}

#[test]
fn an_alias_still_held_is_advertised_at_the_quality_of_the_latest_to_listen() {
    let mut advertised = Advertised::default();
    for (listener, quality) in [(1, 150), (2, 180), (3, 200)] {
        advertised.hold(listener::Id(listener), chat("CHAT", quality));
    }
    for listener in [2, 1, 3] {
        advertised.listen(listener::Id(listener), None);
    }
    assert_eq!(advertised.release(listener::Id(3), None), [told("CHAT", 150)]);
    assert_eq!(advertised.release(listener::Id(1), None), [told("CHAT", 180)]);
    assert_eq!(advertised.release(listener::Id(2), None), [withdrawn("CHAT")]);
}

#[test]
fn a_listener_that_holds_nothing_changes_nothing() {
    let mut advertised = listening([(1, chat("LEMCHT", 255))]);
    assert_eq!(advertised.listen(listener::Id(2), None), []);
    assert_eq!(advertised.release(listener::Id(2), None), []);
}

#[test]
fn the_nodes_own_alias_is_advertised_for_no_listener() {
    let mut advertised = listening([(1, chat("LEMCHT", 255)), (2, chat("CHAT", 200))]);
    let (cht, chat) = (told("LEMCHT", 255), told("CHAT", 200));
    assert_eq!(advertised.everything(Some(alias("LEMCHT"))), [chat]);
    assert_eq!(advertised.everything(Some(alias("OZARK"))), [cht, chat]);
    assert_eq!(advertised.everything(None), [cht, chat]);
    assert_eq!(advertised.release(listener::Id(1), Some(alias("LEMCHT"))), []);
    advertised.hold(listener::Id(3), both());
    assert_eq!(advertised.listen(listener::Id(3), Some(alias("LEMCHT"))), [chat]);
}
