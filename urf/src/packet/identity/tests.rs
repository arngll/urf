// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;

use proptest::prelude::*;
use proptest::sample::Index;
use strum::IntoEnumIterator;

use super::*;
use crate::types::rose::Address;
use crate::types::station::testing::id;
use crate::wire::Bounded;
use crate::wire::ax25;
use crate::wire::link::{Framing, Modulation};
use crate::wire::station::NeighborOptions;

fn port(name: &str) -> port::Name {
    port::Name::parse(name).unwrap()
}

fn x121(digits: &str) -> Address {
    Address::parse(digits).unwrap()
}

fn neighbor(callsign: &str, netrom: Option<NeighborSettings>) -> Neighbor {
    Neighbor {
        port: port("vhf"),
        address: id(callsign),
        via: Path::DIRECT,
        mode: None,
        netrom,
        options: NeighborOptions::default(),
    }
}

fn status(neighbor: Neighbor, configured: bool) -> NeighborStatus {
    NeighborStatus {
        neighbor,
        configured,
        heard_in: None,
        last_heard: None,
        frames_sent: 0,
        frames_received: 0,
        bytes_sent: 0,
        bytes_received: 0,
        conditions: None,
        quality: None,
    }
}

fn quality(quality: u8) -> NeighborSettings {
    NeighborSettings { quality: Quality::new(quality), inp3: false }
}

fn route(prefix: &str, neighbor: &str) -> rose::RouteEntry {
    let route = rose::Route {
        prefix: x121(prefix),
        digits: Bounded::new(4).unwrap(),
        neighbor: id(neighbor),
        port: port("vhf"),
    };
    route.into()
}

#[test]
fn a_configured_neighbor_the_file_does_not_name_is_stale_and_a_learned_one_is_not() {
    let table = [
        status(neighbor("VK2DOT", Some(quality(100))), true),
        status(neighbor("G8BPQ", Some(quality(100))), true),
        status(neighbor("W1AW", None), false),
    ];
    assert_eq!(
        stale_neighbors(&table, &[neighbor("VK2DOT", Some(quality(200)))]),
        [NeighborRemove { port: port("vhf"), address: id("G8BPQ") }]
    );
}

#[test]
fn a_rose_route_the_file_does_not_name_is_stale() {
    let (kept, gone) = (route("3100000000", "K2ABC-7"), route("3200000000", "K2ABC-7"));
    assert_eq!(
        stale_routes(&[kept.clone(), gone.clone()], &[kept]),
        [RouteRemove::Rose(gone.route)]
    );
}

const KZ2X: &str = r#"
packetd { address unix "/run/packetd.sock" }
netrom {
    id "KZ2X-1"
    alias "KZ2X"
    route "W2XYZ" port="vhf" quality=192 inp3=#true
}
rose {
    ax25 "KZ2X-7"
    address "3100123456"
    address "3100123457"
    route "3100" mask=4 via="K2ABC-7" port="vhf"
}
arngll {
    address "KZ2X"
}
port "vhf" {
    address "KZ2X"
    digipeat "WIDE1-1" "RELAY"
}
"#;

#[test]
fn a_packetctl_file_is_where_packetd_is_and_the_identity_neighbors_and_routes_it_names() {
    let file = File::parse(KZ2X).unwrap();
    assert_eq!(file.packetd, Some(crate::dial::Address::Unix("/run/packetd.sock".into())));
    assert_eq!(
        file.identity,
        Identity {
            station: station::Identity {
                netrom: Some(netrom::Node {
                    address: id("KZ2X-1"),
                    alias: Some(Alias::new("KZ2X").unwrap()),
                }),
                rose: Some(rose::Node {
                    ax25: id("KZ2X-7"),
                    address: x121("3100123456"),
                    coverage: vec![x121("3100123457")],
                }),
                arngll: Some(arngll::Address::parse("KZ2X").unwrap()),
                ports: vec![PortIdentity {
                    port: port("vhf"),
                    digipeat: vec![id("WIDE1-1"), id("RELAY")],
                    address: Some(id("KZ2X")),
                }],
            },
            neighbors: vec![
                neighbor(
                    "W2XYZ",
                    Some(NeighborSettings { quality: Quality::new(192), inp3: true })
                ),
                neighbor("K2ABC-7", None),
            ],
            routes: vec![route("3100000000", "K2ABC-7")],
        }
    );
}

#[test]
fn a_neighbor_that_both_net_rom_and_a_rose_route_name_is_configured_once() {
    let file = File::parse(
        r#"
netrom {
    id "KZ2X-1"
    route "K2ABC-7" port="vhf" quality=192
}
rose {
    ax25 "KZ2X-7"
    address "3100123456"
    route "3100" via="K2ABC-7" port="vhf"
    route "3200" via="K2ABC-7" port="vhf"
}
"#,
    )
    .unwrap();
    assert_eq!(file.identity.neighbors, [neighbor("K2ABC-7", Some(quality(192)))]);
}

#[test]
fn a_ports_neighbor_gives_the_path_and_mode_of_the_neighbor_a_route_names() {
    let file = File::parse(
        r#"
netrom {
    id "KZ2X-1"
    route "K2ABC-7" port="vhf" quality=192
    route "K2ABC-7" port="hf" quality=100
}
rose {
    ax25 "KZ2X-7"
    address "3100123456"
    route "3100" via="W2XYZ" port="vhf"
}
port "vhf" {
    neighbor "K2ABC-7" via="RELAY, WIDE1-1" mode="G3RUH9600 IL2PC"
    neighbor "W2XYZ" via="RELAY"
    neighbor "N7LEM" mode="AFSK1200 IL2P"
}
"#,
    )
    .unwrap();
    let path = |hops: &[&str]| Path::new(hops.iter().map(|hop| id(hop)).collect()).unwrap();
    let mode = |modulation, framing| Some(Mode { modulation, framing });
    assert_eq!(
        file.identity.neighbors,
        [
            Neighbor {
                via: path(&["RELAY", "WIDE1-1"]),
                mode: mode(Modulation::G3ruh9600, Framing::Il2pc),
                ..neighbor("K2ABC-7", Some(quality(192)))
            },
            Neighbor { port: port("hf"), ..neighbor("K2ABC-7", Some(quality(100))) },
            Neighbor { via: path(&["RELAY"]), ..neighbor("W2XYZ", None) },
            Neighbor { mode: mode(Modulation::Afsk1200, Framing::Il2p), ..neighbor("N7LEM", None) },
        ]
    );
}

#[test]
fn a_ports_neighbors_options_are_given_to_packetd() {
    let text = r#"
rose {
    ax25 "KZ2X-7"
    address "3100123456"
    route "3100" via="K2ABC-7" port="vhf"
}
port "vhf" {
    neighbor "W2XYZ"
    neighbor "K2ABC-7" {
        options {
            nointerrupts
            long-info-fields
        }
    }
}
"#;
    let file = File::parse(text).unwrap();
    let options = NeighborOptions {
        link: BTreeSet::from([ax25::Workaround::LongInfoFields]),
        call: BTreeSet::from([rose::Workaround::NoInterrupts]),
    };
    let k2abc = Neighbor { options, ..neighbor("K2ABC-7", None) };
    assert_eq!(file.identity.neighbors, [k2abc, neighbor("W2XYZ", None)]);
}

#[test]
fn every_option_is_read_by_its_name() {
    let text = r#"
port "vhf" {
    neighbor "K2ABC-7" {
        options {
            long-info-fields
            segment-unnegotiated
            long-data-packets
            message-per-packet
            nointerrupts
            resend-after-reset
        }
    }
}
"#;
    let file = File::parse(text).unwrap();
    let options = NeighborOptions {
        link: ax25::Workaround::iter().collect(),
        call: rose::Workaround::iter().collect(),
    };
    assert_eq!(file.identity.neighbors, [Neighbor { options, ..neighbor("K2ABC-7", None) }]);
}

#[test]
fn an_option_packetd_does_not_have_is_refused_naming_it() {
    let refused = File::parse(
        "port \"vhf\" {\n    neighbor \"K2ABC\" {\n        options {\n            keep-link-up\n        }\n    }\n}\n",
    )
    .unwrap_err();
    assert_eq!(
        refused.to_string(),
        "invalid value for port vhf neighbor options: 'keep-link-up' (no such option)"
    );
}

#[test]
fn a_ports_neighbor_that_cannot_be_one_is_refused_naming_it() {
    let refused = |line: &str| {
        File::parse(&format!("port \"vhf\" {{\n    {line}\n}}\n")).unwrap_err().to_string()
    };
    assert_eq!(
        refused(r#"neighbor "K2ABC" mode="il2p""#),
        "invalid value for port vhf neighbor: 'il2p' (a mode is a modulation and a framing)"
    );
    assert_eq!(
        refused(r#"neighbor "K2ABC" mode="WARBLE IL2P""#),
        "invalid value for port vhf neighbor: 'WARBLE IL2P' (a mode is a modulation and a framing)"
    );
    assert_eq!(
        refused(r#"neighbor "K2ABC" via="A1A,A2A,A3A,A4A,A5A,A6A,A7A,A8A,A9A""#),
        "invalid value for port vhf neighbor: 'A1A,A2A,A3A,A4A,A5A,A6A,A7A,A8A,A9A' \
         (a path is at most 8 digipeaters)"
    );
}

#[test]
fn a_digipeaters_packetctl_file_names_only_its_port() {
    let file = File::parse("port \"2m\" {\n    address \"N7LEM-1\"\n    digipeat \"WIDE1-1\"\n}\n")
        .unwrap();
    assert_eq!(file.packetd, None);
    assert_eq!(
        file.identity,
        Identity {
            station: station::Identity {
                ports: vec![PortIdentity {
                    port: port("2m"),
                    digipeat: vec![id("WIDE1-1")],
                    address: Some(id("N7LEM-1")),
                }],
                ..station::Identity::default()
            },
            neighbors: Vec::new(),
            routes: Vec::new(),
        }
    );
}

#[test]
fn what_is_not_an_identity_is_refused_naming_it() {
    let refused = |kdl: &str| File::parse(kdl).unwrap_err().to_string();
    assert_eq!(
        refused("netrom {\n    alias \"KZ2X\"\n}\n"),
        "missing required parameter: netrom id"
    );
    assert_eq!(
        refused("netrom {\n    id \"KZ2X-16\"\n}\n"),
        "invalid value for netrom id: 'KZ2X-16' (not a callsign: SSID out of range (0-15): 16)"
    );
    assert_eq!(
        refused("node {\n    callsign \"KZ2X\"\n}\n"),
        "configuration does not match the schema:\n  \
         line 1: unknown key \"node\" at the top level (did you mean \"rose\"?)"
    );
    assert_eq!(
        refused("netrom {\n    id \"KZ2X\"\n    route \"W2XYZ\" port=\"vhf\" quality=300\n}\n"),
        "invalid value for netrom route: '300' (a quality is 1 to 255)"
    );
    assert_eq!(
        refused("rose {\n    ax25 \"KZ2X-7\"\n}\n"),
        "missing required parameter: rose address"
    );
    assert_eq!(refused("netrom {"), "not KDL: Failed to parse KDL document");
    assert_eq!(refused("arngll {\n}\n"), "missing required parameter: arngll address");
    assert_eq!(
        refused("netrom {\n    callsign \"KZ2X\"\n}\n"),
        "configuration does not match the schema:\n  line 2: unknown key \"callsign\" in netrom"
    );
    assert_eq!(
        refused("port \"vhf\" {\n    callsign \"KZ2X\"\n}\n"),
        "configuration does not match the schema:\n  line 2: unknown key \"callsign\" in port"
    );
    assert_eq!(
        refused("rose {\n    callsign \"KZ2X\"\n}\n"),
        "configuration does not match the schema:\n  line 2: unknown key \"callsign\" in rose"
    );
    assert_eq!(
        refused("rose {\n    address \"2043651001\"\n}\n"),
        "missing required parameter: rose ax25"
    );
    assert_eq!(
        refused("arngll \"KZ2X\"\n"),
        "configuration does not match the schema:\n  \
         line 1: \"arngll\" at the top level takes no values, got 1\n  \
         line 1: \"arngll\" at the top level takes a block"
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_text_is_a_packetctl_file_or_is_refused(
        text in any::<String>(),
        at in any::<Index>(),
        put in any::<char>(),
    ) {
        let mut altered: Vec<char> = KZ2X.chars().collect();
        *at.get_mut(&mut altered) = put;
        for text in [text, altered.into_iter().collect()] {
            if let Err(refused) = File::parse(&text) {
                prop_assert!(!refused.to_string().is_empty());
            }
        }
    }
}
