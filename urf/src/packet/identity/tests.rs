// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::time::Duration;

use packet_api::v1;
use proptest::prelude::*;
use proptest::sample::Index;
use strum::IntoEnumIterator;

use super::*;
use crate::ax25;
use crate::netrom::wire::NegativeLimit;
use crate::packet::double::{Double, serve_control};
use crate::packet::link::{Framing, Modulation};
use crate::packet::wire::Bounded;
use crate::rose::{Address, MaxCalls};
use crate::station::testing::id;
use crate::station::wire::{NeighborOptions, RouteAdd, Routes};
use crate::station::{Ssid, SsidRange};

async fn control(double: Double) -> (tempfile::TempDir, Control) {
    let dir = tempfile::tempdir().unwrap();
    let at = crate::dial::SocketPath::new(dir.path().join("control.sock")).unwrap();
    serve_control(double, &at).await;
    (dir, Control::over(crate::dial::dial_lazy(&at.into())))
}

fn port(name: &str) -> port::Name {
    name.parse().unwrap()
}

fn x121(digits: &str) -> Address {
    digits.parse::<Address>().unwrap()
}

fn neighbor(callsign: &str, netrom: Option<NeighborSettings>) -> Neighbor {
    Neighbor {
        port: port("vhf"),
        address: id(callsign),
        via: Path::DIRECT,
        mode: None,
        netrom,
        max_calls: None,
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
        rose: None,
        opening: None,
    }
}

fn quality(quality: u8) -> NeighborSettings {
    NeighborSettings { quality: Quality::new(quality), inp3: None }
}

fn route(prefix: &str, neighbor: &str) -> rose::wire::Route {
    rose::wire::Route {
        prefix: x121(prefix),
        digits: Bounded::new(4).unwrap(),
        neighbor: id(neighbor),
        port: port("vhf"),
    }
}

fn named_node(address: &str, ax25: &str) -> rose::wire::NamedNode {
    rose::wire::NamedNode { ax25: id(ax25), address: x121(address) }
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
    assert_eq!(stale_routes(&[kept.clone(), gone.clone()], &[kept]), [RouteRemove::Rose(gone)]);
}

const KZ2X: &str = r#"
packetd { control unix "/run/packetd-control/control.sock" }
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
    node "2080175526" "F6BVP-10"
    node "2080-175520" "f6bvp-8"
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
fn a_packetctl_file_reaches_packetd_by_a_socket_and_by_nothing_else() {
    let refused = File::parse("packetd { control tcp \"127.0.0.1:7320\"; }").unwrap_err();
    assert_eq!(
        refused.to_string(),
        "configuration does not match the schema:\n  \
         line 1: unknown address kind \"tcp\" in packetd; a control address is unix"
    );
}

#[test]
fn a_packetctl_file_may_name_the_address_the_operator_calls_from() {
    let operator = |text: &str| {
        File::parse(text).map(|file| file.operator).map_err(|refused| refused.to_string())
    };
    assert_eq!(operator("operator \"kz2x-7\""), Ok(Some("KZ2X-7".parse().unwrap())));
    assert_eq!(operator(KZ2X), Ok(None));
    assert_eq!(
        operator("operator \"KZ2X-77\""),
        Err("invalid value for operator: 'KZ2X-77' \
             (not an address: SSID out of range (0-15): 77)"
            .to_owned())
    );
}

#[test]
fn a_packetctl_file_may_name_the_socket_where_packetd_serves_its_clients() {
    let server = |line: &str| {
        let control = "control unix \"/run/packetd-control/control.sock\"";
        File::parse(&format!("packetd {{\n    {control}\n    {line}\n}}\n"))
            .map(|file| file.packetd.unwrap().server)
            .map_err(|refused| refused.to_string())
    };
    let unix = "unix:/run/packetd/client.sock".parse().unwrap();
    assert_eq!(server("server unix \"/run/packetd/client.sock\""), Ok(Some(unix)));
    let url = "http://192.0.2.7:50052".parse().unwrap();
    assert_eq!(server("server url \"http://192.0.2.7:50052\""), Ok(Some(url)));
    assert_eq!(
        server("server tcp \"127.0.0.1\" 50052"),
        Err("configuration does not match the schema:\n  \
             line 3: unknown address kind \"tcp\" in packetd; a server address is unix or url"
            .to_owned())
    );
}

#[test]
fn a_packetctl_file_is_where_packetd_is_and_the_identity_neighbors_and_routes_it_names() {
    let file = File::parse(KZ2X).unwrap();
    let control = "/run/packetd-control/control.sock".parse().unwrap();
    assert_eq!(file.packetd, Some(Packetd { control, server: None }));
    assert_eq!(
        file.identity,
        Identity {
            station: station::wire::Identity {
                netrom: Some(netrom::wire::Node {
                    id: id("KZ2X-1"),
                    alias: Some(Alias::new("KZ2X").unwrap()),
                    addresses: Default::default(),
                }),
                rose: Some(rose::wire::Node {
                    ax25: id("KZ2X-7"),
                    address: x121("3100123456"),
                    coverage: vec![x121("3100123457")],
                    far_ends: Default::default(),
                }),
                flexnet: None,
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
                    Some(NeighborSettings {
                        quality: Quality::new(192),
                        inp3: Some(Default::default())
                    })
                ),
                neighbor("K2ABC-7", None),
            ],
            routes: vec![route("3100000000", "K2ABC-7")],
            rose_nodes: vec![
                named_node("2080175526", "F6BVP-10"),
                named_node("2080175520", "F6BVP-8"),
            ],
        }
    );
}

fn flexnet_given(block: &str) -> Result<Identity, String> {
    File::parse(block).map(|file| file.identity).map_err(|refused| refused.to_string())
}

#[test]
fn a_flexnet_block_gives_the_node_its_range_and_neighbors_and_configures_each_neighbor() {
    let identity = flexnet_given(
        r#"
flexnet {
    id "kz2x-3"
    highest_ssid 9
    neighbor "N7LEM" port="vhf"
    neighbor "DB0FHN-2" port="vhf" passive=#true
}
"#,
    );
    let neighbor_on_vhf =
        |passive| flexnet::wire::Neighbor { port: port("vhf"), passive, relaxed: false };
    let node = flexnet::wire::Node {
        addresses: flexnet::Addresses {
            callsign: id("KZ2X").callsign(),
            ssids: SsidRange::new(Ssid::S3, Ssid::S9).unwrap(),
        },
        neighbors: [(id("DB0FHN-2"), neighbor_on_vhf(true)), (id("N7LEM"), neighbor_on_vhf(false))]
            .into(),
    };
    let station = station::wire::Identity { flexnet: Some(node), ..Default::default() };
    let neighbors = vec![neighbor("DB0FHN-2", None), neighbor("N7LEM", None)];
    assert_eq!(identity, Ok(Identity { station, neighbors, routes: vec![], rose_nodes: vec![] }));
    assert_eq!(flexnet_given("").unwrap().station.flexnet, None);
}

#[test]
fn a_flexnet_neighbor_is_relaxed_only_if_its_line_says_so() {
    let identity = flexnet_given(
        r#"
flexnet {
    id "N7LEM-3"
    neighbor "VK2DOT" port="vhf" relaxed=#true
    neighbor "DB0FHN" port="vhf" passive=#true relaxed=#true
    neighbor "HB9AK" port="vhf" relaxed=#false
    neighbor "W1AW" port="vhf"
}
"#,
    );
    let given = identity.unwrap().station.flexnet.unwrap().neighbors;
    let on_vhf = |passive, relaxed| flexnet::wire::Neighbor { port: port("vhf"), passive, relaxed };
    let expected = [
        (id("DB0FHN"), on_vhf(true, true)),
        (id("HB9AK"), on_vhf(false, false)),
        (id("VK2DOT"), on_vhf(false, true)),
        (id("W1AW"), on_vhf(false, false)),
    ];
    assert_eq!(given, expected.into());
}

#[test]
fn whether_a_flexnet_neighbor_is_relaxed_is_true_or_false() {
    let flexnet = "flexnet {\n    id \"KZ2X-3\"\n    \
                   neighbor \"N7LEM\" port=\"vhf\" relaxed=1\n}\n";
    assert_eq!(
        flexnet_given(flexnet).unwrap_err(),
        "invalid value for flexnet neighbor: '1' (relaxed is #true or #false)"
    );
}

#[test]
fn a_flexnet_node_given_no_highest_ssid_answers_for_its_one_address() {
    let node = flexnet_given("flexnet { id \"KZ2X-3\"; }\n").unwrap().station.flexnet.unwrap();
    let only = flexnet::Addresses { callsign: id("KZ2X").callsign(), ssids: Ssid::S3.into() };
    assert_eq!(node, flexnet::wire::Node { addresses: only, neighbors: Default::default() });
}

#[test]
fn a_flexnet_block_that_cannot_be_one_is_refused_naming_what_is_wrong() {
    let refused = |keys: &str| {
        flexnet_given(&format!("flexnet {{\n    id \"KZ2X-3\"\n{keys}\n}}\n")).unwrap_err()
    };
    assert_eq!(
        refused("    highest_ssid 2"),
        "invalid value for flexnet highest_ssid: '2' (it is below the SSID of the node's address)"
    );
    assert_eq!(
        refused("    highest_ssid 16"),
        "invalid value for flexnet highest_ssid: '16' (an SSID is 0 to 15)"
    );
    assert_eq!(
        refused("    highest_ssid 7\n    neighbor \"N7LEM\""),
        "missing required parameter: flexnet neighbor port"
    );
    assert_eq!(
        refused("    highest_ssid 7\n    neighbor \"N7LEM-16\" port=\"vhf\""),
        "invalid value for flexnet neighbor: 'N7LEM-16' \
         (not an address: SSID out of range (0-15): 16)"
    );
    assert_eq!(
        refused("    highest_ssid 7\n    neighbor \"N7LEM\" port=\"vhf\" passive=1"),
        "invalid value for flexnet neighbor: '1' (passive is #true or #false)"
    );
    assert_eq!(
        refused(
            "    highest_ssid 7\n    neighbor \"N7LEM\" port=\"vhf\"\n    \
             neighbor \"N7LEM\" port=\"hf\""
        ),
        "invalid value for flexnet neighbor: 'N7LEM' (listed twice)"
    );
    assert_eq!(
        refused("    highest_ssid 7\n    neighbor \"KZ2X-7\" port=\"vhf\""),
        "invalid value for flexnet neighbor: 'KZ2X-7' (in the node's own range)"
    );
    assert_eq!(
        flexnet_given("flexnet {\n    highest_ssid 7\n}\n").unwrap_err(),
        "missing required parameter: flexnet id"
    );
    assert_eq!(
        flexnet_given("flexnet {\n    id \"KZ2X-16\"\n}\n").unwrap_err(),
        "invalid value for flexnet id: 'KZ2X-16' (not an address: SSID out of range (0-15): 16)"
    );
}

#[test]
fn the_reserve_stanza_gives_the_station_addresses_beside_the_nodes() {
    let file = File::parse(
        r#"
netrom {
    id "KZ2X-1"
}
rose {
    ax25 "KZ2X-7"
    address "3100123456"
    address "3100123457"
}
reserve {
    address netrom "kz2x-6"
    address rose "3100123459"
    address netrom "KZ2X-5"
    address rose "3100123458"
}
"#,
    )
    .unwrap();
    let station = file.identity.station;
    assert_eq!(
        station.netrom.unwrap(),
        netrom::wire::Node {
            id: id("KZ2X-1"),
            alias: None,
            addresses: [id("KZ2X-5"), id("KZ2X-6")].into(),
        }
    );
    assert_eq!(
        station.rose.unwrap(),
        rose::wire::Node {
            ax25: id("KZ2X-7"),
            address: x121("3100123456"),
            coverage: vec![x121("3100123457"), x121("3100123458"), x121("3100123459")],
            far_ends: Default::default(),
        }
    );
}

#[test]
fn a_reserve_stanza_that_cannot_be_one_is_refused_naming_what_is_wrong() {
    let refused = |reserve: &str| {
        let node = "netrom { id \"KZ2X-1\"; }\nrose { ax25 \"KZ2X-7\"; address \"3100123456\"; }\n";
        File::parse(&format!("{node}reserve {{\n    {reserve}\n}}\n")).unwrap_err().to_string()
    };
    assert_eq!(
        refused(r#"address ax25 "KZ2X-6""#),
        "configuration does not match the schema:\n  \
         line 4: \"address ax25\" in reserve: an AX.25 address needs no reservation"
    );
    assert_eq!(
        refused(r#"address tcp "KZ2X-6""#),
        "configuration does not match the schema:\n  \
         line 4: unknown address kind \"tcp\" in reserve; a reserve address is netrom or rose"
    );
    assert_eq!(
        refused(r#"address "KZ2X-6""#),
        "configuration does not match the schema:\n  \
         line 4: unknown address kind \"KZ2X-6\" in reserve; a reserve address is netrom or rose"
    );
    assert_eq!(
        refused("address netrom"),
        "configuration does not match the schema:\n  \
         line 4: \"address netrom\" in reserve takes 1 value, got 0"
    );
    assert_eq!(
        refused(r#"address netrom "KZ2X-16""#),
        "invalid value for reserve address netrom: 'KZ2X-16' (SSID out of range (0-15): 16)"
    );
    assert_eq!(
        refused(r#"address rose "31001234""#),
        "invalid value for reserve address rose: '31001234' (ROSE address must be 10 digits, got 8)"
    );
    assert_eq!(
        refused(r#"address netrom "KZ2X-6"; address netrom "kz2x-6""#),
        "invalid value for reserve address netrom: 'KZ2X-6' (listed twice)"
    );
    assert_eq!(
        refused(r#"address rose "3100123458"; address rose "3100123458""#),
        "invalid value for reserve address rose: '3100123458' (listed twice)"
    );
}

#[test]
fn an_address_of_the_nodes_own_is_not_reserved_as_well() {
    let refused = |kdl: &str| File::parse(kdl).unwrap_err().to_string();
    assert_eq!(
        refused("netrom { id \"KZ2X-1\"; }\nreserve { address netrom \"KZ2X-1\"; }\n"),
        "the netrom block and the reserve stanza are both configured at KZ2X-1"
    );
    for address in ["3100123456", "3100123457"] {
        let rose = "rose { ax25 \"KZ2X-7\"; address \"3100123456\"; address \"3100123457\"; }";
        assert_eq!(
            refused(&format!("{rose}\nreserve {{ address rose \"{address}\"; }}\n")),
            format!("the rose block and the reserve stanza are both configured at {address}")
        );
    }
}

#[test]
fn the_netrom_rose_and_flexnet_nodes_may_have_one_address() {
    let file = File::parse(
        r#"
netrom { id "KZ2X-3"; }
rose { ax25 "KZ2X-3"; address "3100123456"; }
flexnet { id "KZ2X-3"; highest_ssid 9; }
"#,
    );
    let station = file.unwrap().identity.station;
    assert_eq!(station.netrom.unwrap().id, id("KZ2X-3"));
    assert_eq!(station.rose.unwrap().ax25, id("KZ2X-3"));
    assert_eq!(station.flexnet.unwrap().addresses.lowest(), id("KZ2X-3"));
}

#[test]
fn an_address_is_reserved_only_beside_a_node_of_its_protocol() {
    let refused = |kdl: &str| File::parse(kdl).unwrap_err().to_string();
    assert_eq!(
        refused(
            "rose { ax25 \"KZ2X-7\"; address \"3100123456\"; }\n\
             reserve { address netrom \"KZ2X-6\"; }\n"
        ),
        "missing required parameter: netrom, which the reserve stanza needs for KZ2X-6"
    );
    assert_eq!(
        refused("netrom { id \"KZ2X-1\"; }\nreserve { address rose \"3100123458\"; }\n"),
        "missing required parameter: rose, which the reserve stanza needs for 3100123458"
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
fn a_ports_neighbor_gives_the_channel_limit_of_the_neighbor_a_route_names() {
    let file = File::parse(
        r#"
rose {
    ax25 "KZ2X-7"
    address "3100123456"
    route "3100" via="K2ABC-7" port="vhf"
    route "2080" via="W2XYZ" port="vhf"
}
port "vhf" {
    neighbor "K2ABC-7" max_calls=254
}
"#,
    )
    .unwrap();
    let limited = Neighbor { max_calls: MaxCalls::try_from(254).ok(), ..neighbor("K2ABC-7", None) };
    assert_eq!(file.identity.neighbors, [limited, neighbor("W2XYZ", None)]);
}

fn refusal_of_max_calls(limit: &str) -> String {
    let text = format!("port \"vhf\" {{\n    neighbor \"K2ABC\" max_calls={limit}\n}}\n");
    File::parse(&text).unwrap_err().to_string()
}

#[test]
fn a_channel_limit_of_zero_is_refused_naming_the_neighbor() {
    assert_eq!(
        refusal_of_max_calls("0"),
        "invalid value for port vhf neighbor K2ABC max_calls: '0' (a channel limit is 1 to 4095)"
    );
}

#[test]
fn a_channel_limit_above_the_lci_field_is_refused_naming_the_neighbor() {
    assert_eq!(
        refusal_of_max_calls("4096"),
        "invalid value for port vhf neighbor K2ABC max_calls: '4096' \
         (a channel limit is 1 to 4095)"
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
            long_info_fields
        }
    }
}
"#;
    let file = File::parse(text).unwrap();
    let options = NeighborOptions {
        link: BTreeSet::from([ax25::wire::Workaround::LongInfoFields]),
        call: BTreeSet::from([rose::wire::Workaround::NoInterrupts]),
        no_diagnostics: false,
        dce_when_restarts_cross: false,
        calls_survive_link_reset: false,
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
            long_info_fields
            segment_unnegotiated
            long_data_packets
            message_per_packet
            nointerrupts
            resend_after_reset
            confirms_collisions
            nodiagnostics
            dce_when_restarts_cross
            calls_survive_link_reset
        }
    }
}
"#;
    let file = File::parse(text).unwrap();
    let options = NeighborOptions {
        link: ax25::wire::Workaround::iter().collect(),
        call: rose::wire::Workaround::iter().collect(),
        no_diagnostics: true,
        dce_when_restarts_cross: true,
        calls_survive_link_reset: true,
    };
    assert_eq!(file.identity.neighbors, [Neighbor { options, ..neighbor("K2ABC-7", None) }]);
}

fn prefixes_given(stanzas: &str) -> Result<rose::wire::FarEnds, String> {
    let text =
        format!("rose {{\n    ax25 \"KZ2X-7\"\n    address \"3100123456\"\n    {stanzas}\n}}\n");
    let file = File::parse(&text).map_err(|refused| refused.to_string())?;
    Ok(file.identity.station.rose.unwrap().far_ends)
}

#[test]
fn a_prefix_block_gives_the_rose_node_the_options_of_an_address_prefix() {
    let text = r#"
rose {
    ax25 "KZ2X-7"
    address "3100123456"
    route "2080" via="K2ABC-7" port="vhf"
    prefix "2080" {
        options {
            message_per_packet
            nointerrupts
        }
    }
    prefix "310099" mask=4 {
        options {
            long_data_packets
        }
    }
    prefix "0" mask=0 {
        options {
            resend_after_reset
        }
    }
}
"#;
    let identity = File::parse(text).unwrap().identity;
    assert_eq!(
        identity.station.rose.unwrap().far_ends,
        rose::wire::FarEnds::from([
            (
                x121("2080000000").prefix(4),
                BTreeSet::from([
                    rose::wire::Workaround::MessagePerPacket,
                    rose::wire::Workaround::NoInterrupts,
                ]),
            ),
            (
                x121("3100000000").prefix(4),
                BTreeSet::from([rose::wire::Workaround::LongDataPackets])
            ),
            (
                x121("0000000000").prefix(0),
                BTreeSet::from([rose::wire::Workaround::ResendAfterReset])
            ),
        ])
    );
    assert_eq!(identity.routes, [route("2080000000", "K2ABC-7")]);
    assert_eq!(identity.neighbors, [neighbor("K2ABC-7", None)]);
}

#[test]
fn every_call_option_is_read_in_a_prefix_block_by_its_name() {
    let every = "long_data_packets; message_per_packet; nointerrupts; resend_after_reset; \
                 confirms_collisions";
    assert_eq!(
        prefixes_given(&format!("prefix \"2080\" {{ options {{ {every}; }}; }}")),
        Ok(rose::wire::FarEnds::from([(
            x121("2080000000").prefix(4),
            rose::wire::Workaround::iter().collect()
        )]))
    );
}

#[test]
fn an_option_a_prefix_cannot_have_is_refused_saying_why() {
    let refused = |option| {
        prefixes_given(&format!("prefix \"2080\" {{ options {{ {option}; }}; }}")).unwrap_err()
    };
    assert_eq!(
        refused("long_info_fields"),
        "invalid value for rose prefix 2080 options: 'long_info_fields' \
         (a neighbor's option, not a prefix's)"
    );
    assert_eq!(
        refused("segment_unnegotiated"),
        "invalid value for rose prefix 2080 options: 'segment_unnegotiated' \
         (a neighbor's option, not a prefix's)"
    );
    assert_eq!(
        refused("nodiagnostics"),
        "invalid value for rose prefix 2080 options: 'nodiagnostics' \
         (a neighbor's option, not a prefix's)"
    );
    assert_eq!(
        refused("dce_when_restarts_cross"),
        "invalid value for rose prefix 2080 options: 'dce_when_restarts_cross' \
         (a neighbor's option, not a prefix's)"
    );
    assert_eq!(
        refused("calls_survive_link_reset"),
        "invalid value for rose prefix 2080 options: 'calls_survive_link_reset' \
         (a neighbor's option, not a prefix's)"
    );
    assert_eq!(
        refused("keep_link_up"),
        "invalid value for rose prefix 2080 options: 'keep_link_up' (no such option)"
    );
}

#[test]
fn a_far_end_block_is_an_unknown_key() {
    assert_eq!(
        prefixes_given("far_end \"2080\" { options { nointerrupts; }; }").unwrap_err(),
        "configuration does not match the schema:\n  line 4: unknown key \"far_end\" in rose"
    );
}

#[test]
fn a_prefix_block_without_options_is_refused() {
    let missing = "missing required parameter: rose prefix 2080 options";
    assert_eq!(prefixes_given("prefix \"2080\"").unwrap_err(), missing);
    assert_eq!(prefixes_given("prefix \"2080\" { options { }; }").unwrap_err(), missing);
}

#[test]
fn a_prefix_block_is_of_1_to_10_digits_given_once_and_its_mask_0_to_10() {
    let options = "{ options { nointerrupts; }; }";
    assert_eq!(
        prefixes_given(&format!("prefix \"20x0\" {options}")).unwrap_err(),
        "invalid value for rose prefix: '20x0' (a prefix is 1 to 10 digits)"
    );
    assert_eq!(
        prefixes_given(&format!("prefix \"2080\" mask=11 {options}")).unwrap_err(),
        "invalid value for rose prefix: '11' (a mask is 0 to 10 digits)"
    );
    assert_eq!(
        prefixes_given(&format!(
            "prefix \"2080\" {options}\n    prefix \"208099\" mask=4 {options}"
        ))
        .unwrap_err(),
        "invalid value for rose prefix: '208099' (a prefix is given once)"
    );
}

fn nodes_named(lines: &str) -> Result<Vec<rose::wire::NamedNode>, String> {
    let text =
        format!("rose {{\n    ax25 \"KZ2X-7\"\n    address \"3100123456\"\n    {lines}\n}}\n");
    let file = File::parse(&text).map_err(|refused| refused.to_string())?;
    Ok(file.identity.rose_nodes)
}

#[test]
fn two_rose_nodes_may_be_at_one_address() {
    assert_eq!(
        nodes_named("node \"2080175526\" \"F6BVP-10\"; node \"2080175526\" \"F6BVP-8\""),
        Ok(vec![named_node("2080175526", "F6BVP-10"), named_node("2080175526", "F6BVP-8")])
    );
}

#[test]
fn a_rose_node_named_twice_is_refused() {
    assert_eq!(
        nodes_named("node \"2080175526\" \"F6BVP-10\"; node \"2080175520\" \"f6bvp-10\""),
        Err("invalid value for rose node: 'F6BVP-10' (listed twice)".to_owned())
    );
}

#[test]
fn a_rose_node_is_an_x121_address_and_an_ax25_address_and_nothing_more() {
    let refused = |line| nodes_named(line).unwrap_err();
    assert_eq!(
        refused("node \"2080\" \"F6BVP-10\""),
        "invalid value for rose node: '2080' (ROSE address must be 10 digits, got 4)"
    );
    assert_eq!(
        refused("node \"2080175526\" \"F6BVP-16\""),
        "invalid value for rose node: 'F6BVP-16' (not an address: SSID out of range (0-15): 16)"
    );
    assert_eq!(refused("node 2080175526 \"F6BVP-10\""), "missing required parameter: rose node");
    assert_eq!(
        refused("node \"2080175526\" 10"),
        "missing required parameter: rose node 2080175526"
    );
    assert_eq!(
        refused("node \"2080175526\""),
        "configuration does not match the schema:\n  \
         line 4: \"node\" in rose takes 2 values, got 1"
    );
    assert_eq!(
        refused("node \"2080175526\" \"F6BVP-10\" note=\"Paris\""),
        "configuration does not match the schema:\n  \
         line 4: \"node\" in rose takes no properties, got \"note\""
    );
}

#[test]
fn options_on_a_rose_route_are_refused_saying_where_they_go() {
    let refused = |options| {
        prefixes_given(&format!("route \"2080\" via=\"K2ABC-7\" port=\"vhf\" {{ {options}; }}"))
            .unwrap_err()
    };
    let expected = "invalid value for rose route: 'options' \
                    (a call's options are set by address, in a prefix block)";
    assert_eq!(refused("options { nointerrupts; }"), expected);
    assert_eq!(refused("options { }"), expected);
}

#[tokio::test]
async fn apply_sends_the_far_ends_with_the_rose_node() {
    let (double, recorder) = Double::recording();
    let (_dir, control) = control(double).await;
    recorder.neighbors_as(Vec::new());
    recorder.routes_as(Routes::default());
    let text = r#"
rose {
    ax25 "KZ2X-7"
    address "3100123456"
    prefix "2080" {
        options {
            message_per_packet
        }
    }
}
"#;
    File::parse(text).unwrap().identity.apply(&control).await.unwrap();
    assert_eq!(
        control.configuration().await.unwrap().identity.rose,
        Some(rose::wire::Node {
            ax25: id("KZ2X-7"),
            address: x121("3100123456"),
            coverage: vec![],
            far_ends: rose::wire::FarEnds::from([(
                x121("2080000000").prefix(4),
                BTreeSet::from([rose::wire::Workaround::MessagePerPacket]),
            )]),
        })
    );
}

#[tokio::test]
async fn apply_puts_the_alternates_for_a_prefix_in_the_files_order() {
    let (double, recorder) = Double::recording();
    let (_dir, control) = control(double).await;
    let there = route("2080000000", "K2ABC-7");
    let alternate = route("2080000000", "W2XYZ");
    let new = route("3100000000", "W2XYZ");
    recorder.neighbors_as(Vec::new());
    recorder
        .routes_as(Routes { rose: vec![alternate.clone(), there.clone()], ..Routes::default() });
    let rose = Rose {
        node: rose::wire::Node {
            ax25: id("KZ2X-7"),
            address: x121("3100123456"),
            coverage: vec![],
            far_ends: Default::default(),
        },
        routes: vec![there.clone(), alternate.clone(), new.clone()],
        named_nodes: vec![],
    };
    let identity = Identity::new(None, None, Some(&rose), None, None, &[], &Reserve::default());
    identity.apply(&control).await.unwrap();
    let sent = |route: &rose::wire::Route| v1::RouteAddRequest::from(RouteAdd::Rose(route.clone()));
    assert_eq!(recorder.routes_added(), [sent(&there), sent(&alternate), sent(&new)]);
    let removed = v1::RouteRemoveRequest::from(RouteRemove::Rose(alternate.clone()));
    assert_eq!(recorder.routes_removed(), [removed]);
    assert_eq!(control.routes().await.unwrap().rose, [there, alternate, new]);
}

#[tokio::test]
async fn apply_makes_the_named_rose_nodes_those_of_the_file() {
    let (double, recorder) = Double::recording();
    let (_dir, control) = control(double).await;
    recorder.neighbors_as(Vec::new());
    let kept = named_node("2080175526", "F6BVP-10");
    let gone = named_node("2080175511", "F6BVP-11");
    let elsewhere = named_node("2080175500", "F6BVP-8");
    let moved = named_node("2080175520", "F6BVP-8");
    recorder.routes_as(Routes { rose_nodes: vec![kept, gone, elsewhere], ..Routes::default() });
    let text = r#"
rose {
    ax25 "KZ2X-7"
    address "3100123456"
    node "2080175526" "F6BVP-10"
    node "2080175520" "F6BVP-8"
}
"#;
    File::parse(text).unwrap().identity.apply(&control).await.unwrap();
    let removed = [gone, elsewhere].map(|node| RouteRemove::RoseNode(node).into());
    assert_eq!(recorder.routes_removed(), removed);
    let added = [kept, moved].map(|node| RouteAdd::RoseNode(node).into());
    assert_eq!(recorder.routes_added(), added);
    assert_eq!(control.routes().await.unwrap().rose_nodes, [kept, moved]);
}

#[test]
fn a_rose_route_out_of_the_files_order_for_its_prefix_is_removed_to_be_added_again() {
    let [a, b, c] = ["K2ABC-7", "W2XYZ", "N7LEM"].map(|via| route("2080000000", via));
    let elsewhere = route("3100000000", "W2XYZ");
    let removed = |there: &[&rose::wire::Route]| {
        let there: Vec<_> = there.iter().copied().cloned().collect();
        stale_routes(&there, &[a.clone(), b.clone(), c.clone(), elsewhere.clone()])
    };
    let remove = |route: &rose::wire::Route| RouteRemove::Rose(route.clone());
    assert_eq!(removed(&[&a, &b, &c, &elsewhere]), []);
    assert_eq!(removed(&[&elsewhere, &a, &b]), []);
    assert_eq!(removed(&[&b, &a, &c]), [remove(&b), remove(&c)]);
    assert_eq!(removed(&[&c, &b, &a]), [remove(&c), remove(&b)]);
    assert_eq!(removed(&[&a, &c]), [remove(&c)]);
}

const ROUTED: &str = r#"
rose {
    ax25 "KZ2X-7"
    address "3100123456"
    route "2080" via="K2ABC-7" port="vhf"
}
"#;

#[tokio::test]
async fn apply_configures_the_node_among_all_its_neighbors_and_then_removes_the_stale_ones() {
    let (double, recorder) = Double::recording();
    let (called, mut calls) = tokio::sync::mpsc::unbounded_channel();
    let (_dir, control) = control(Double { called: Some(called), ..double }).await;
    recorder.neighbors_as(vec![status(neighbor("G8BPQ", None), true)]);
    recorder.routes_as(Routes::default());
    File::parse(ROUTED).unwrap().identity.apply(&control).await.unwrap();
    let expected = ["neighbor_add", "route_add", "configure", "neighbor_remove"];
    let changes = std::iter::from_fn(|| calls.try_recv().ok()).filter(|c| expected.contains(c));
    assert_eq!(changes.collect::<Vec<_>>(), expected);
}

#[tokio::test]
async fn apply_configures_the_node_though_packetd_refuses_a_neighbor_or_route() {
    let (double, recorder) = Double::recording();
    let (_dir, control) = control(double).await;
    let identity = File::parse(ROUTED).unwrap().identity;
    assert!(identity.apply(&control).await.is_err());
    assert_eq!(control.configuration().await.unwrap().identity, identity.station);
    assert_eq!(recorder.routes_added(), []);
}

#[test]
fn an_option_packetd_does_not_have_is_refused_naming_it() {
    let refused = File::parse(
        "port \"vhf\" {\n    neighbor \"K2ABC\" {\n        options {\n            keep_link_up\n        }\n    }\n}\n",
    )
    .unwrap_err();
    assert_eq!(
        refused.to_string(),
        "invalid value for port vhf neighbor options: 'keep_link_up' (no such option)"
    );
}

#[test]
fn a_neighbors_option_listed_twice_is_refused_naming_it() {
    let refused = File::parse(
        "port \"vhf\" {\n    neighbor \"K2ABC\" {\n        options {\n            nointerrupts\n            nointerrupts\n        }\n    }\n}\n",
    )
    .unwrap_err();
    assert_eq!(
        refused.to_string(),
        "invalid value for port vhf neighbor options: 'nointerrupts' (listed twice)"
    );
}

#[test]
fn a_prefixs_option_listed_twice_is_refused_naming_it() {
    assert_eq!(
        prefixes_given("prefix \"2080\" { options { nointerrupts; nointerrupts; }; }").unwrap_err(),
        "invalid value for rose prefix 2080 options: 'nointerrupts' (listed twice)"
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
            station: station::wire::Identity {
                ports: vec![PortIdentity {
                    port: port("2m"),
                    digipeat: vec![id("WIDE1-1")],
                    address: Some(id("N7LEM-1")),
                }],
                ..station::wire::Identity::default()
            },
            neighbors: Vec::new(),
            routes: Vec::new(),
            rose_nodes: Vec::new(),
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
        "invalid value for netrom id: 'KZ2X-16' (not an address: SSID out of range (0-15): 16)"
    );
    assert_eq!(
        refused("port \"vhf\" {\n    digipeat 7\n}\n"),
        "invalid value for port vhf: '7' (a digipeat address is a callsign, with or without an SSID)"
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
        refused(
            "netrom {\n    id \"KZ2X\"\n    route \"W2XYZ\" port=\"vhf\" quality=192 negative_limit=\"30s\"\n}\n"
        ),
        "invalid value for netrom route: '30s' (negative_limit is for a neighbor with inp3=#true)"
    );
    assert_eq!(
        refused("netrom {\n    id \"KZ2X\"\n    own_address \"KZ2X-5\"\n}\n"),
        "configuration does not match the schema:\n  line 3: unknown key \"own_address\" in netrom"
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

fn negative_limit(settings: &str) -> Result<NegativeLimit, String> {
    let route = format!("route \"W2XYZ\" port=\"vhf\" quality=192 inp3=#true {settings}");
    let file = File::parse(&format!("netrom {{\n    id \"KZ2X\"\n    {route}\n}}\n"));
    let neighbors = file.map_err(|e| e.to_string())?.identity.neighbors;
    Ok(neighbors[0].netrom.unwrap().inp3.unwrap().negative_limit)
}

#[test]
fn an_inp3_neighbor_has_ten_seconds_for_word_of_a_lost_route_unless_the_file_says_otherwise() {
    let after = |millis| NegativeLimit::after(Duration::from_millis(millis)).unwrap();
    assert_eq!(negative_limit(""), Ok(after(10_000)));
    assert_eq!(negative_limit("negative_limit=\"30s\""), Ok(after(30_000)));
    assert_eq!(negative_limit("negative_limit=\"1m 500ms\""), Ok(after(60_500)));
    assert_eq!(negative_limit("negative_limit=\"none\""), Ok(NegativeLimit::NONE));
}

#[test]
fn a_negative_limit_that_is_zero_or_not_a_time_is_refused() {
    for (given, shown) in [("\"0s\"", "0s"), ("\"-5s\"", "-5s"), ("\"soon\"", "soon"), ("30", "30")]
    {
        assert_eq!(
            negative_limit(&format!("negative_limit={given}")),
            Err(format!(
                "invalid value for netrom route: '{shown}' \
                 (a negative_limit is a time more than zero, such as \"30s\", or \"none\")"
            ))
        );
    }
}

#[test]
fn a_negative_limit_is_shown_as_it_is_written() {
    for text in ["10s", "1m 30s", "500ms", "none"] {
        assert_eq!(text.parse::<NegativeLimit>().unwrap().to_string(), text);
    }
}
