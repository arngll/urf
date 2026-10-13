// SPDX-License-Identifier: ISC

use super::*;

fn id(call: &str) -> station::Id {
    station::Id::try_from(call).unwrap()
}

fn alias(text: &str) -> Alias {
    Alias::new(text).unwrap()
}

fn quality(q: u8) -> Quality {
    Quality::new(q).unwrap()
}

fn chat(text: &str, q: u8) -> Advertisement {
    Advertisement {
        station: id("N7LEM-2"),
        aliases: vec![(alias(text), quality(q))],
    }
}

#[test]
fn a_listener_holding_an_advertisement_advertises_each_alias() {
    let mut advertised = Advertised::default();
    let both = Advertisement {
        station: id("N7LEM-2"),
        aliases: vec![
            (alias("LEMCHT"), quality(255)),
            (alias("CHAT"), quality(200)),
        ],
    };
    assert_eq!(
        advertised.hold(listener::Id(1), both),
        vec![
            Change::Advertise(id("N7LEM-2"), alias("LEMCHT"), quality(255)),
            Change::Advertise(id("N7LEM-2"), alias("CHAT"), quality(200)),
        ]
    );
}

#[test]
fn the_only_holder_released_withdraws_the_station() {
    let mut advertised = Advertised::default();
    advertised.hold(listener::Id(1), chat("LEMCHT", 255));
    assert_eq!(
        advertised.release(listener::Id(1)),
        vec![Change::Withdraw(id("N7LEM-2"))]
    );
}

#[test]
fn an_earlier_holder_released_changes_nothing_while_a_later_one_holds() {
    let mut advertised = Advertised::default();
    advertised.hold(listener::Id(1), chat("LEMCHT", 255));
    advertised.hold(listener::Id(2), chat("LEMCHT", 255));
    assert_eq!(advertised.release(listener::Id(1)), vec![]);
    assert_eq!(
        advertised.release(listener::Id(2)),
        vec![Change::Withdraw(id("N7LEM-2"))]
    );
}

#[test]
fn the_latest_holder_released_advertises_the_holder_before_it_again() {
    let mut advertised = Advertised::default();
    advertised.hold(listener::Id(1), chat("LEMCHT", 255));
    advertised.hold(listener::Id(2), chat("CHAT", 200));
    assert_eq!(
        advertised.release(listener::Id(2)),
        vec![Change::Advertise(
            id("N7LEM-2"),
            alias("LEMCHT"),
            quality(255)
        )]
    );
    assert_eq!(
        advertised.release(listener::Id(1)),
        vec![Change::Withdraw(id("N7LEM-2"))]
    );
}

#[test]
fn a_listener_that_holds_nothing_released_changes_nothing() {
    let mut advertised = Advertised::default();
    advertised.hold(listener::Id(1), chat("LEMCHT", 255));
    assert_eq!(advertised.release(listener::Id(2)), vec![]);
    assert_eq!(advertised.release(listener::Id(2)), vec![]);
}

#[test]
fn holders_of_other_stations_do_not_keep_a_station_advertised() {
    let mut advertised = Advertised::default();
    advertised.hold(listener::Id(1), chat("LEMCHT", 255));
    advertised.hold(
        listener::Id(2),
        Advertisement {
            station: id("N7LEM-3"),
            aliases: vec![(alias("LEMBBS"), quality(255))],
        },
    );
    assert_eq!(
        advertised.release(listener::Id(1)),
        vec![Change::Withdraw(id("N7LEM-2"))]
    );
}
