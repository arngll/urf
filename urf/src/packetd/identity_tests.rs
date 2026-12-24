// SPDX-License-Identifier: ISC

use crate::config::Config;
use crate::packet::identity::Identity;
use crate::types::netrom::Alias;
use crate::types::netrom::routing::Quality;
use crate::types::station::testing::id;
use crate::types::{arngll, port, rose::Address};
use crate::wire::ax25::Path;
use crate::wire::netrom::{self, NeighborSettings};
use crate::wire::station::{self, Neighbor, NeighborOptions, PortIdentity};
use crate::wire::{Bounded, rose};

fn config(kdl: &str) -> Config {
    crate::config::parse_kdl_station_config(&format!("station {{ id \"N7LEM\" }}\n{kdl}"))
        .unwrap()
        .into_config()
}

fn vhf() -> port::Name {
    port::Name::parse("vhf").unwrap()
}

fn vk2dot(inp3: bool) -> Neighbor {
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

fn lemnod() -> netrom::Node {
    netrom::Node {
        address: id("N7LEM-3"),
        alias: Some(Alias::parse("LEMNOD").unwrap()),
        own_addresses: Default::default(),
    }
}

#[test]
fn a_station_that_names_no_identity_leaves_packetds_alone() {
    assert_eq!(super::identity(&config("")), None);
}

#[test]
fn the_identity_and_routes_are_what_the_configuration_names() {
    let identity = super::identity(&config(
        r#"
netrom {
    id "N7LEM-3"
    alias "LEMNOD"
    route "VK2DOT" port="vhf" quality=200 inp3=#true
}
rose {
    ax25 "N7LEM"
    address "3100555123"
    route "3100" via="VK2DOT" port="vhf"
}
arngll { address "N7LEM" }
port "vhf" {
    address "N7LEM-1"
    digipeat "RELAY"
}
"#,
    ));
    let expected = Identity {
        station: station::Identity {
            netrom: Some(lemnod()),
            rose: Some(rose::Node {
                ax25: id("N7LEM"),
                address: Address::parse("3100555123").unwrap(),
                coverage: Vec::new(),
                far_ends: Default::default(),
            }),
            arngll: Some(arngll::Address::parse("N7LEM").unwrap()),
            ports: vec![PortIdentity {
                port: vhf(),
                digipeat: vec![id("RELAY")],
                address: Some(id("N7LEM-1")),
            }],
        },
        neighbors: vec![vk2dot(true)],
        routes: vec![rose::Route {
            prefix: Address::parse("3100000000").unwrap(),
            digits: Bounded::new(4).unwrap(),
            neighbor: id("VK2DOT"),
            port: vhf(),
        }],
    };
    assert_eq!(identity, Some(expected));
}

const NETROM: &str = r#"
netrom {
    id "N7LEM-3"
    alias "LEMNOD"
    route "VK2DOT" port="vhf" quality=200
}
"#;

#[test]
fn station_kdl_and_packetctl_kdl_read_one_netrom_block_alike() {
    let expected = Identity {
        station: station::Identity { netrom: Some(lemnod()), ..Default::default() },
        neighbors: vec![vk2dot(false)],
        routes: Vec::new(),
    };
    assert_eq!(super::identity(&config(NETROM)).unwrap(), expected);
    let packetctl = crate::packet::identity::File::parse(NETROM).unwrap().identity;
    assert_eq!(packetctl, expected);
}

#[test]
fn a_netrom_block_without_an_alias_gives_the_node_none() {
    let identity = super::identity(&config("netrom {\n    id \"N7LEM-3\"\n}\n")).unwrap();
    assert_eq!(
        identity.station.netrom,
        Some(netrom::Node {
            address: id("N7LEM-3"),
            alias: None,
            own_addresses: Default::default()
        })
    );
}
