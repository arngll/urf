// SPDX-License-Identifier: ISC

use crate::Config;
use crate::destinations::Destinations;
use urf::ax25::wire::Path;
use urf::netrom::routing::Quality;
use urf::netrom::wire::{Inp3Settings, NegativeLimit, NeighborSettings};
use urf::netrom::{self, Alias};
use urf::packet::identity::Identity;
use urf::packet::wire::Bounded;
use urf::rose::Address;
use urf::station;
use urf::station::testing::id;
use urf::station::wire::{Neighbor, NeighborOptions, PortIdentity};
use urf::{arngll, flexnet, port, rose};

fn config(kdl: &str) -> Config {
    crate::testing::parse(&format!(
        "station {{ id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }}\n{kdl}"
    ))
    .unwrap()
}

fn listeners(config: &Config) -> super::Listeners {
    super::listeners(config, &Destinations::from_config(config).unwrap())
}

fn stated(kdl: &str) -> Option<Identity> {
    let config = config(kdl);
    super::identity(&config, &listeners(&config))
}

fn vhf() -> port::Name {
    "vhf".parse().unwrap()
}

fn vk2dot(inp3: Option<Inp3Settings>) -> Neighbor {
    Neighbor {
        port: vhf(),
        address: id("VK2DOT"),
        via: Path::DIRECT,
        mode: None,
        netrom: Some(NeighborSettings { quality: Quality::new(200), inp3 }),
        max_calls: None,
        options: NeighborOptions::default(),
    }
}

fn lemnod() -> netrom::wire::Node {
    netrom::wire::Node {
        id: id("N7LEM-3"),
        alias: Some(Alias::parse("LEMNOD").unwrap()),
        addresses: Default::default(),
    }
}

#[test]
fn a_station_that_names_no_identity_leaves_packetds_alone() {
    assert_eq!(stated(""), None);
}

#[test]
fn the_identity_and_routes_are_what_the_configuration_names() {
    let identity = stated(
        r#"
netrom {
    id "N7LEM-3"
    route "VK2DOT" port="vhf" quality=200 inp3=#true negative_limit="none"
}
services {
    node { address netrom "LEMNOD" }
}
rose {
    ax25 "N7LEM"
    address "3100555123"
    route "3100" via="VK2DOT" port="vhf"
    node "2080175526" "F6BVP-10"
}
arngll { address "N7LEM" }
port "vhf" {
    address "N7LEM-1"
    digipeat "RELAY"
}
"#,
    );
    let expected = Identity {
        station: station::wire::Identity {
            netrom: Some(lemnod()),
            rose: Some(rose::wire::Node {
                ax25: id("N7LEM"),
                address: "3100555123".parse::<Address>().unwrap(),
                coverage: Vec::new(),
                far_ends: Default::default(),
            }),
            flexnet: None,
            arngll: Some(arngll::Address::parse("N7LEM").unwrap()),
            ports: vec![PortIdentity {
                port: vhf(),
                digipeat: vec![id("RELAY")],
                address: Some(id("N7LEM-1")),
            }],
        },
        neighbors: vec![vk2dot(Some(Inp3Settings { negative_limit: NegativeLimit::NONE }))],
        routes: vec![rose::wire::Route {
            prefix: "3100000000".parse::<Address>().unwrap(),
            digits: Bounded::new(4).unwrap(),
            neighbor: id("VK2DOT"),
            port: vhf(),
        }],
        rose_nodes: vec![rose::wire::NamedNode {
            ax25: id("F6BVP-10"),
            address: "2080175526".parse::<Address>().unwrap(),
        }],
    };
    assert_eq!(identity, Some(expected));
}

#[test]
fn station_kdl_and_packetctl_kdl_name_one_netrom_node_alike() {
    let expected = Identity {
        station: station::wire::Identity { netrom: Some(lemnod()), ..Default::default() },
        neighbors: vec![vk2dot(None)],
        routes: Vec::new(),
        rose_nodes: Vec::new(),
    };
    let station = r#"
netrom {
    id "N7LEM-3"
    route "VK2DOT" port="vhf" quality=200
}
services {
    node { address netrom "LEMNOD" }
}
"#;
    assert_eq!(stated(station).unwrap(), expected);
    let packetctl = r#"
netrom {
    id "N7LEM-3"
    alias "LEMNOD"
    route "VK2DOT" port="vhf" quality=200
}
"#;
    let packetctl = urf::packet::identity::File::parse(packetctl).unwrap().identity;
    assert_eq!(packetctl, expected);
}

#[test]
fn the_nodes_alias_names_the_netrom_node_and_is_advertised_as_no_services() {
    let config = config(
        r#"
netrom { id "N7LEM-3" }
services {
    node { address ax25 "N7LEM-2"; address netrom "LEMHUB" }
}
"#,
    );
    let destinations = Destinations::from_config(&config).unwrap();
    assert_eq!(destinations.advertised().collect::<Vec<_>>(), []);
    let listeners = super::listeners(&config, &destinations);
    assert_eq!(listeners.netrom, [(id("N7LEM-3"), Vec::new())].into());
    assert_eq!(
        super::identity(&config, &listeners).unwrap().station.netrom,
        Some(netrom::wire::Node {
            id: id("N7LEM-3"),
            alias: Some(Alias::parse("LEMHUB").unwrap()),
            addresses: Default::default(),
        })
    );
}

#[test]
fn a_node_without_a_netrom_address_has_no_alias() {
    let identity = stated("netrom {\n    id \"N7LEM-3\"\n}\n").unwrap();
    assert_eq!(
        identity.station.netrom,
        Some(netrom::wire::Node { id: id("N7LEM-3"), alias: None, addresses: Default::default() })
    );
}

const SERVICES: &str = r#"
netrom {
    id "N7LEM-3"
}
reserve {
    address netrom "N7LEM-9"
}
services {
    node { address ax25 "N7LEM-3"; address netrom "LEMNOD" }
    bbs { address ax25 "N7LEM-1"; address netrom "LEMBBS" quality=200 }
    chat { address ax25 "N7LEM-2"; address netrom "LEMCHT" quality=200 }
}
"#;

#[test]
fn the_identity_has_the_address_of_every_service_advertised_beside_those_reserved() {
    let node = stated(SERVICES).unwrap().station.netrom.unwrap();
    assert_eq!(node.id, id("N7LEM-3"));
    assert_eq!(node.addresses, [id("N7LEM-1"), id("N7LEM-2"), id("N7LEM-9")].into());
}

#[test]
fn every_netrom_name_listened_on_is_an_address_of_the_identitys() {
    let config = config(SERVICES);
    let listeners = listeners(&config);
    let node = super::identity(&config, &listeners).unwrap().station.netrom.unwrap();
    let names = listeners.netrom();
    let at: Vec<_> = names.iter().map(|name| name.whole_address().unwrap()).collect();
    assert_eq!(at, [id("N7LEM-1"), id("N7LEM-2"), id("N7LEM-3")]);
    assert!(names.iter().all(|name| name.is_at(&node.all_addresses())));
}

#[test]
fn a_reserved_rose_address_is_the_stations_and_its_services_do_not_listen_there() {
    let config = config(
        r#"
rose {
    ax25 "N7LEM"
    address "3100555123"
    address "3100555124"
}
reserve {
    address rose "3100555125"
}
"#,
    );
    let x121 = |digits: &str| digits.parse::<Address>().unwrap();
    let listeners = listeners(&config);
    let node = super::identity(&config, &listeners).unwrap().station.rose.unwrap();
    assert_eq!(node.address, x121("3100555123"));
    assert_eq!(node.coverage, [x121("3100555124"), x121("3100555125")]);
    let at = |digits| {
        rose::wire::Name::new(rose::wire::Station { address: x121(digits), ax25: id("N7LEM") })
    };
    assert_eq!(listeners.rose(&node), [at("3100555123"), at("3100555124")]);
}

#[test]
fn the_identity_has_the_addresses_of_lsockemuds_interfaces_and_no_service_listens_there() {
    let config = config(
        r#"
netrom { id "N7LEM-3" }
rose {
    ax25 "N7LEM"
    address "3100555123"
}
reserve {
    address netrom "N7LEM-9"
    address rose "3100555125"
}
tnc { address unix "/run/packetd/client.sock" }
services {
    chat { address ax25 "N7LEM-2"; address netrom "LEMCHT" quality=200 }
}
lsockemud {
    interface "ax0" { ax25 { port "vhf"; id "N7LEM-4" } }
    interface "nr0" { netrom { id "N7LEM-5"; alias "LEMLNX" } }
    interface "rose0" { rose { address "3100555126" } }
}
"#,
    );
    let x121 = |digits: &str| digits.parse::<Address>().unwrap();
    let listeners = listeners(&config);
    let station = super::identity(&config, &listeners).unwrap().station;
    let netrom = station.netrom.unwrap();
    assert_eq!(netrom.id, id("N7LEM-3"));
    assert_eq!(netrom.addresses, [id("N7LEM-2"), id("N7LEM-5"), id("N7LEM-9")].into());
    let node = station.rose.unwrap();
    assert_eq!(node.coverage, [x121("3100555125"), x121("3100555126")]);
    let at = |call| {
        rose::wire::Name::new(rose::wire::Station { address: x121("3100555123"), ax25: id(call) })
    };
    assert_eq!(listeners.rose(&node), [at("N7LEM"), at("N7LEM-2")]);
}

#[test]
fn a_service_that_answers_ax25_on_every_port_answers_a_rose_call_to_its_callsign() {
    let config = config(
        r#"
rose {
    ax25 "N7LEM-10"
    address "3100555123"
    address "3100555124"
}
tnc { address unix "/run/packetd/client.sock" }
services {
    node { address ax25 "N7LEM-2" }
    chat { address ax25 "N7LEM-4"; address ax25 "LEMCHT" ports="vhf" }
}
"#,
    );
    let listeners = listeners(&config);
    let node = super::identity(&config, &listeners).unwrap().station.rose.unwrap();
    let at = |digits: &str, call| {
        rose::wire::Name::new(rose::wire::Station {
            address: digits.parse::<Address>().unwrap(),
            ax25: id(call),
        })
    };
    assert_eq!(
        listeners.rose(&node),
        [
            at("3100555123", "N7LEM"),
            at("3100555123", "N7LEM-2"),
            at("3100555123", "N7LEM-4"),
            at("3100555123", "N7LEM-10"),
            at("3100555124", "N7LEM"),
            at("3100555124", "N7LEM-2"),
            at("3100555124", "N7LEM-4"),
            at("3100555124", "N7LEM-10"),
        ]
    );
}

#[test]
fn services_advertised_by_a_station_with_no_netrom_block_make_it_no_node() {
    let services = r#"
port "vhf" { address "N7LEM-1" }
services {
    bbs { address ax25 "N7LEM-1"; address netrom "LEMBBS" quality=200 }
}
"#;
    assert_eq!(stated(services).unwrap().station.netrom, None);
}

#[test]
fn the_kz2x_example_gives_packetd_its_neighbors_and_its_rose_route() {
    let kdl = include_str!("../../../docs/stationd/stations/kz2x/station.kdl");
    let config = crate::testing::parse(kdl).unwrap();
    let identity = super::identity(&config, &listeners(&config)).unwrap();
    let neighbors: Vec<_> = identity
        .neighbors
        .iter()
        .map(|Neighbor { address, port, netrom, .. }| {
            (address.to_string(), port.to_string(), netrom.unwrap().inp3.is_some())
        })
        .collect();
    let expected = [
        ("KA5D-7", "inet", true),
        ("HB1BBS", "inet", false),
        ("KY2D", "inet", false),
        ("N3HYM", "inet", false),
        ("KW1U", "inet", true),
    ];
    let expected = expected.map(|(call, port, inp3)| (call.to_owned(), port.to_owned(), inp3));
    assert_eq!(neighbors, expected);
    let node = identity.station.netrom.unwrap();
    assert_eq!((node.id, node.alias), (id("KZ2X-3"), Some(Alias::parse("KZNODE").unwrap())));
    let node = identity.station.rose.unwrap();
    assert_eq!((node.ax25, node.address), (id("KZ2X"), "2403110100".parse::<Address>().unwrap()));
    assert_eq!(identity.routes.len(), 1);
    assert_eq!(identity.station.arngll, Some(arngll::Address::parse("KZ2X").unwrap()));
}

#[test]
fn a_station_with_only_a_flexnet_block_gives_packetd_its_node_and_neighbors() {
    let identity = stated(
        r#"
flexnet {
    id "N7LEM-3"
    highest_ssid 9
    neighbor "VK2DOT" port="vhf" passive=#true
}
"#,
    );
    let node = flexnet::wire::Node {
        addresses: flexnet::Addresses {
            callsign: id("N7LEM").callsign(),
            ssids: station::SsidRange::new(station::Ssid::S3, station::Ssid::S9).unwrap(),
        },
        neighbors: [(
            id("VK2DOT"),
            flexnet::wire::Neighbor { port: vhf(), passive: true, relaxed: false },
        )]
        .into(),
    };
    let expected = Identity {
        station: station::wire::Identity { flexnet: Some(node), ..Default::default() },
        neighbors: vec![Neighbor { netrom: None, ..vk2dot(None) }],
        routes: Vec::new(),
        rose_nodes: Vec::new(),
    };
    assert_eq!(identity, Some(expected));
}
