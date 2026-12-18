// SPDX-License-Identifier: ISC

use proptest::prelude::*;
use urf::types::station::testing::id;

use super::*;

fn ham(text: &str) -> urf::types::arngll::Address {
    urf::types::arngll::Address::parse(text).unwrap()
}

fn rose(digits: &str) -> urf::types::rose::Address {
    urf::types::rose::Address::parse_str(digits).unwrap()
}

#[test]
fn a_station_with_an_arnce_form_is_known_by_it() {
    let mut stations = Addresses::default();
    assert_eq!(stations.of(ham("N6DRC")), Address([0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00]));
    let mut ax25 = Addresses::default();
    assert_eq!(ax25.of(id("W1AW")), Address([0x02, 0x94, 0x21, 0x8F, 0xC0, 0x00]));
    assert_eq!(ax25.of(id("W1AW-15")), Address([0x02, 0x94, 0x21, 0x95, 0xCC, 0xC8]));
    assert_eq!(ax25.of(id("KJ6QOH-11")), Address([0xEA, 0x46, 0x71, 0x6C, 0xA0, 0xF1]));
}

#[test]
fn a_station_with_none_is_given_one_and_keeps_it() {
    let mut ax25 = Addresses::default();
    assert_eq!(ax25.of(id("KJ6QOH-15")), Address([0x06, 0, 0, 0, 0, 1]));
    assert_eq!(ax25.of(id("KJ6QOH-10")), Address([0x06, 0, 0, 0, 0, 2]));
    assert_eq!(ax25.of(id("KJ6QOH-15")), Address([0x06, 0, 0, 0, 0, 1]));
    let mut hosts = Addresses::default();
    assert_eq!(hosts.of(rose("3100000001")), Address([0x06, 0, 0, 0, 0, 1]));
}

#[test]
fn an_address_names_its_station_or_none() {
    let mut ax25 = Addresses::default();
    ax25.of(id("KJ6QOH-15"));
    assert_eq!(ax25.station(Address([0x06, 0, 0, 0, 0, 1])), Some(id("KJ6QOH-15")));
    assert_eq!(ax25.station(Address([0x02, 0x94, 0x21, 0x8F, 0xC0, 0x00])), Some(id("W1AW")));
    assert_eq!(ax25.station(Address([0xEA, 0x46, 0x71, 0x6C, 0xA0, 0xF1])), Some(id("KJ6QOH-11")));
    assert_eq!(ax25.station(Address([0x06, 0, 0, 0, 0, 9])), None);
    assert_eq!(ax25.station(Address::BROADCAST), None);
    let mut arngll = Addresses::default();
    assert_eq!(arngll.station(Address([0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00])), Some(ham("N6DRC")));
    arngll.of(ham("VI2BMARC50"));
    assert_eq!(arngll.station(Address([0x06, 0, 0, 0, 0, 1])), Some(ham("VI2BMARC50")));
}

#[test]
fn group_addresses_are_told_apart() {
    assert!(Address::BROADCAST.is_group());
    assert!(Address([0x33, 0x33, 0, 0, 0, 1]).is_group());
    assert!(!Address([0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00]).is_group());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn an_assigned_address_is_no_arnce_form_and_names_its_station(
        callsigns in proptest::collection::btree_set("[A-Z0-9]{6}-1[05]", 1..20),
    ) {
        let mut ax25 = Addresses::default();
        for callsign in &callsigns {
            let station = id(callsign);
            let address = ax25.of(station);
            prop_assert_eq!(address.0[0] & 0b111, 0b110);
            prop_assert_eq!(urf::types::arngll::Eui48::from(address.0).ham_addr(), None);
            prop_assert_eq!(ax25.station(address), Some(station));
        }
    }
}

#[test]
fn the_device_is_known_by_its_interfaces_address() {
    let ax25 = crate::config::Link::Ax25(crate::config::Ax25 {
        port: urf::types::port::Name::parse("vhf").unwrap(),
        id: id("W1AW"),
        mode: crate::config::Mode::Datagram,
        neighbors: std::collections::BTreeMap::new(),
        arp: std::collections::BTreeMap::new(),
    });
    assert_eq!(own(&ax25), Address([0x02, 0x94, 0x21, 0x8F, 0xC0, 0x00]));
    let rose = crate::config::Link::Rose(crate::config::Rose {
        address: rose("3100000001"),
        hosts: std::collections::BTreeMap::new(),
    });
    assert_eq!(own(&rose), Address([0x06, 0, 0, 0, 0, 1]));
}
