// SPDX-License-Identifier: ISC

use proptest::prelude::*;
use urf::types::station::testing::id;

use super::*;
use urf::types::arp;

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

    #[test]
    fn a_frame_written_reads_back(
        destination in any::<[u8; 6]>().prop_map(Address),
        source in any::<[u8; 6]>().prop_map(Address),
        kind in prop_oneof![Just(Kind::Ipv4), Just(Kind::Arp), Just(Kind::Ipv6)],
        payload in proptest::collection::vec(any::<u8>(), 0..64),
    ) {
        let bytes = Frame::write(destination, source, kind, &payload);
        let frame = Frame { destination, source, kind, payload: &payload };
        prop_assert_eq!(Frame::read(&bytes), Some(frame));
    }

    #[test]
    fn any_bytes_are_a_frame_or_are_refused(
        addresses in proptest::collection::vec(any::<u8>(), 0..=12),
        number in prop_oneof![Just(IPV4), Just(ARP), Just(IPV6), any::<u16>()],
        payload in proptest::collection::vec(any::<u8>(), 0..64),
    ) {
        let bytes = [&addresses[..], &number.to_be_bytes(), &payload].concat();
        if let Some(frame) = Frame::read(&bytes) {
            let Frame { destination, source, kind, payload } = frame;
            prop_assert_eq!(Frame::write(destination, source, kind, payload), bytes);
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

const N6DRC_MAC: Address = Address([0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00]);
const W1AW_MAC: Address = Address([0x02, 0x94, 0x21, 0x8F, 0xC0, 0x00]);

#[test]
fn a_frame_is_read_to_its_type_and_written_back() {
    let bytes = [&W1AW_MAC.0[..], &N6DRC_MAC.0, &[0x08, 0x00], &[0x45, 0, 0, 20]].concat();
    let read = Frame::read(&bytes).unwrap();
    assert_eq!((read.destination, read.source, read.kind), (W1AW_MAC, N6DRC_MAC, Kind::Ipv4));
    assert_eq!(read.payload, &[0x45, 0, 0, 20]);
    assert_eq!(Frame::write(W1AW_MAC, N6DRC_MAC, Kind::Ipv4, &[0x45, 0, 0, 20]), bytes);
    let other = [&W1AW_MAC.0[..], &N6DRC_MAC.0, &[0x88, 0xCC]].concat();
    assert_eq!(Frame::read(&other).map(|frame| frame.kind), None);
    assert_eq!(Frame::read(&bytes[..13]), None);
}

#[test]
fn the_kernels_arp_goes_out_in_the_links_form_and_comes_back_in_ethernets() {
    let mut stations = Addresses::default();
    let asked = arp::Packet {
        operation: arp::Operation::Request,
        sender_hardware: N6DRC_MAC.0,
        sender: std::net::Ipv4Addr::new(44, 0, 0, 1),
        target_hardware: None,
        target: std::net::Ipv4Addr::new(44, 0, 0, 2),
    };
    let on_air = arp::Packet {
        operation: arp::Operation::Request,
        sender_hardware: ham("N6DRC"),
        sender: asked.sender,
        target_hardware: None,
        target: asked.target,
    };
    assert_eq!(to_link(&stations, &asked), Some(on_air));
    let told = arp::Packet {
        operation: arp::Operation::Reply,
        sender_hardware: ham("W1AW"),
        sender: asked.target,
        target_hardware: Some(ham("N6DRC")),
        target: asked.sender,
    };
    let written = arp::Packet {
        operation: arp::Operation::Reply,
        sender_hardware: W1AW_MAC.0,
        sender: told.sender,
        target_hardware: Some(N6DRC_MAC.0),
        target: told.target,
    };
    assert_eq!(to_ethernet(&mut stations, &told), written);
    let stranger = arp::Packet { sender_hardware: [0x06, 0, 0, 0, 0, 9], ..asked };
    assert_eq!(to_link(&stations, &stranger), None);
}

#[test]
fn neighbor_discovery_options_follow_the_station_table() {
    use urf::codec::nd::{Advertisement, Message};
    let at: std::net::Ipv6Addr = "fe80::5c:acff:fe70:f800".parse().unwrap();
    let told = |link| {
        Message::Advertisement(Advertisement {
            target: at,
            router: false,
            solicited: true,
            overrides: true,
            link,
        })
    };
    let dst: std::net::Ipv6Addr = "fe80::1".parse().unwrap();
    let on_air = urf::codec::nd::write(at, dst, &told(Some(ham("N6DRC"))));
    let mut stations: Addresses<urf::types::arngll::Address> = Addresses::default();
    let written = relinked_to_ethernet(&mut stations, &on_air).unwrap();
    let opening = [2, 1, 0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00];
    assert_eq!(&written[written.len() - 8..], &opening);
    assert_eq!(relinked_to_link(&stations, &written), Ok(on_air));
}

#[test]
fn a_destination_names_a_station_everyone_or_nobody() {
    let mut stations = Addresses::default();
    stations.of(id("KJ6QOH-15"));
    assert_eq!(stations.bound(W1AW_MAC), Bound::Station(id("W1AW")));
    assert_eq!(stations.bound(Address([0x06, 0, 0, 0, 0, 1])), Bound::Station(id("KJ6QOH-15")));
    assert_eq!(stations.bound(Address::BROADCAST), Bound::Everyone);
    assert_eq!(stations.bound(Address([0x01, 0x00, 0x5E, 0, 0, 0xFB])), Bound::Everyone);
    assert_eq!(stations.bound(Address([0x06, 0, 0, 0, 0, 9])), Bound::Nobody);
}
