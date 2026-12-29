// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};

use proptest::collection::{btree_map, btree_set, vec};
use proptest::prelude::*;
use rustix::process::Uid;

use super::*;
use crate::{parse_kdl_station_config, schema};
use urf::dial::SocketPath;
use urf::kdl::{Error, audited, kdl_node, socket_path};
use urf::netrom::Alias;
use urf::rose;
use urf::station;
use urf::station::testing::id;
use urf::{interface, port};

const DESIGN: &str = r#"socket "/run/lsockemud/lsockemud.sock"
allow_routing_updates #true
interface "ax0" {
    ax25 {
        port "vhf"
        id "KZ2X-1"
    }
}
interface "nr0" {
    netrom {
        id "KZ2X-2"
        alias "KZNODE"
    }
}
interface "rose0" {
    rose {
        address "3100123456"
    }
}
user 1000 "KZ2X"
neighbor "KZ2Y-5" {
    options {
        drop-first-datagram-octet
    }
}
"#;

fn parse(stanza: &str) -> Result<Config, Error> {
    Config::parse(&audited(stanza, &schema::LSOCKEMUD)?)
}

fn error(rest: &str) -> String {
    parse(rest).unwrap_err().to_string()
}

fn name(name: &str) -> interface::Name {
    interface::Name::parse(name).unwrap()
}

fn ax25(name: &str, port: &str, station: &str) -> String {
    format!("interface \"{name}\" {{ ax25 {{ port \"{port}\"; id \"{station}\" }} }}\n")
}

fn netrom(name: &str, station: &str) -> String {
    format!("interface \"{name}\" {{ netrom {{ id \"{station}\" }} }}\n")
}

fn rose(name: &str, address: &str) -> String {
    format!("interface \"{name}\" {{ rose {{ address \"{address}\" }} }}\n")
}

#[test]
fn the_designs_configuration_parses() {
    let expected = Config {
        socket: "/run/lsockemud/lsockemud.sock".into(),
        allow_routing_updates: true,
        interfaces: vec![
            Interface {
                name: name("ax0"),
                addressing: Addressing::Ax25 {
                    port: "vhf".parse::<port::Name>().unwrap(),
                    id: id("KZ2X-1"),
                },
            },
            Interface {
                name: name("nr0"),
                addressing: Addressing::Netrom {
                    id: id("KZ2X-2"),
                    alias: Some(Alias::new("KZNODE").unwrap()),
                },
            },
            Interface {
                name: name("rose0"),
                addressing: Addressing::Rose {
                    address: "3100123456".parse::<rose::Address>().unwrap(),
                },
            },
        ],
        users: vec![User { uid: Uid::from_raw(1000), id: id("KZ2X-0") }],
        neighbors: Neighbors(BTreeMap::from([(
            id("KZ2Y-5"),
            BTreeSet::from([Erratum::DropFirstDatagramOctet]),
        )])),
    };
    assert_eq!(parse(DESIGN), Ok(expected));
}

#[test]
fn the_service_socket_is_where_the_library_looks_unless_configured_elsewhere() {
    assert_eq!(parse("").unwrap().socket, std::path::Path::new("/run/lsockemud/lsockemud.sock"));
    assert_eq!(
        parse("socket \"/tmp/l.sock\"\n").unwrap().socket,
        std::path::Path::new("/tmp/l.sock")
    );
    assert_eq!(error("socket \"\"\n"), "socket = \"\": expected a path");
}

#[test]
fn stationd_gives_lsockemud_the_stanza_as_it_was_read_and_packetds_control_socket() {
    let control = "/run/packetd-control/control.sock".parse().unwrap();
    let given = parse(DESIGN).unwrap().stanza(&control);
    let indented: String = DESIGN.lines().map(|line| format!("    {line}\n")).collect();
    assert_eq!(
        given,
        format!(
            "lsockemud {{\n    control \"unix\" \"/run/packetd-control/control.sock\"\n{indented}}}\n"
        )
    );
}

#[test]
fn lsockemud_is_told_that_routing_updates_are_forbidden_and_still_given_the_control_socket() {
    let control = "/run/packetd-control/control.sock".parse().unwrap();
    assert_eq!(
        parse("allow_routing_updates #false\n").unwrap().stanza(&control),
        "lsockemud {\n    control \"unix\" \"/run/packetd-control/control.sock\"\n    \
         socket \"/run/lsockemud/lsockemud.sock\"\n    allow_routing_updates #false\n}\n"
    );
}

#[test]
fn routing_updates_are_allowed_unless_the_configuration_forbids_them() {
    assert!(parse("").unwrap().allow_routing_updates);
    assert!(parse("allow_routing_updates #true\n").unwrap().allow_routing_updates);
    assert!(!parse("allow_routing_updates #false\n").unwrap().allow_routing_updates);
}

#[test]
fn whether_routing_updates_are_allowed_is_a_boolean() {
    assert_eq!(
        error("allow_routing_updates \"no\"\n"),
        "allow_routing_updates = \"no\": expected #true or #false"
    );
}

#[test]
fn a_station_configuration_does_not_say_where_packetds_control_socket_is_for_lsockemud() {
    assert_eq!(
        error("control unix \"/run/packetd-control/control.sock\"\n"),
        "configuration does not match the schema:\n  \
         line 1: unknown key \"control\" at the top level"
    );
}

#[test]
fn a_configuration_may_name_no_interfaces_no_users_and_no_neighbors() {
    let config = parse("").unwrap();
    assert_eq!(config.interfaces, []);
    assert_eq!(config.users, []);
    assert_eq!(config.neighbors, Neighbors::default());
}

#[test]
fn callsigns_and_aliases_fold_to_uppercase() {
    let config = parse(
        "interface \"nr0\" { netrom { id \"kz2x-2\"; alias \"kznode\" } }\nuser 1000 \"kz2x\"\n",
    )
    .unwrap();
    assert_eq!(
        config.interfaces[0].addressing,
        Addressing::Netrom { id: id("KZ2X-2"), alias: Some(Alias::new("KZNODE").unwrap()) }
    );
    assert_eq!(config.users[0].id, id("KZ2X"));
}

#[test]
fn a_netrom_interface_may_go_without_an_alias() {
    let config = parse(&netrom("nr0", "KZ2X-2")).unwrap();
    assert_eq!(
        config.interfaces[0].addressing,
        Addressing::Netrom { id: id("KZ2X-2"), alias: None }
    );
}

#[test]
fn an_interface_name_the_kernel_refuses_is_refused() {
    assert_eq!(
        error(&ax25("ax0123456789abcd", "vhf", "KZ2X-1")),
        "interface = \"ax0123456789abcd\": expected a name of 1 to 15 octets, with no '/', ':' or space, and not . or .."
    );
}

#[test]
fn an_interface_names_one_family() {
    assert_eq!(error("interface \"ax0\" {}\n"), "interface = \"ax0\": names no family");
    assert_eq!(
        error(
            "interface \"ax0\" { ax25 { port \"vhf\"; id \"KZ2X-1\" }; rose { address \"3100123456\" } }\n"
        ),
        "interface = \"ax0\": names more than one family"
    );
}

#[test]
fn an_interface_is_named_once() {
    let twice = format!("{}{}", ax25("ax0", "vhf", "KZ2X-1"), netrom("ax0", "KZ2X-2"));
    assert_eq!(error(&twice), "interface = \"ax0\": named twice");
}

#[test]
fn an_address_belongs_to_one_interface_of_a_family() {
    let ax25_twice = format!("{}{}", ax25("ax0", "vhf", "KZ2X-1"), ax25("ax1", "hf", "KZ2X-1"));
    assert_eq!(error(&ax25_twice), "interface = \"ax1\": has the address of ax0");
    let netrom_twice = format!("{}{}", netrom("nr0", "KZ2X-2"), netrom("nr1", "kz2x-2"));
    assert_eq!(error(&netrom_twice), "interface = \"nr1\": has the address of nr0");
    let rose_twice = format!("{}{}", rose("rose0", "3100123456"), rose("rose1", "3100-123456"));
    assert_eq!(error(&rose_twice), "interface = \"rose1\": has the address of rose0");
}

#[test]
fn one_address_may_be_an_interface_of_each_family() {
    let config =
        parse(&format!("{}{}", ax25("ax0", "vhf", "KZ2X-1"), netrom("nr0", "KZ2X-1"))).unwrap();
    assert_eq!(config.interfaces.len(), 2);
}

#[test]
fn an_ax25_interface_names_a_port_and_an_address() {
    assert_eq!(
        error("interface \"ax0\" { ax25 { id \"KZ2X-1\" } }\n"),
        "missing interface ax25 port"
    );
    assert_eq!(error("interface \"ax0\" { ax25 { port \"vhf\" } }\n"), "missing interface ax25 id");
    assert_eq!(
        error(&ax25("ax0", "v h f", "KZ2X-1")),
        "interface ax25 port = \"v h f\": a port name has a character outside A-Z, a-z, 0-9, - and _: ' '"
    );
    assert_eq!(
        error(&ax25("ax0", "vhf", "KZ2X-16")),
        "interface ax25 id = \"KZ2X-16\": SSID out of range (0-15): 16"
    );
}

#[test]
fn a_netrom_interface_names_an_address_and_perhaps_an_alias() {
    assert_eq!(
        error("interface \"nr0\" { netrom { alias \"KZNODE\" } }\n"),
        "missing interface netrom id"
    );
    assert_eq!(
        error("interface \"nr0\" { netrom { id \"KZ2X-2\"; alias \"KZNODE7\" } }\n"),
        "interface netrom alias = \"KZNODE7\": alias too long (max 6 characters): KZNODE7"
    );
}

#[test]
fn a_rose_interface_names_an_x121_address() {
    assert_eq!(error("interface \"rose0\" { rose {} }\n"), "missing interface rose address");
    assert_eq!(
        error(&rose("rose0", "31001234")),
        "interface rose address = \"31001234\": ROSE address must be 10 digits, got 8"
    );
}

#[test]
fn a_user_is_an_id_and_an_address() {
    assert_eq!(
        error("user -1 \"KZ2X\"\n"),
        "user = \"-1\": expected an integer from 0 to 4294967294"
    );
    assert_eq!(
        error("user 4294967295 \"KZ2X\"\n"),
        "user = \"4294967295\": expected an integer from 0 to 4294967294"
    );
    assert_eq!(error("user \"1000\" \"KZ2X\"\n"), "user = \"1000\": expected an integer");
    assert_eq!(
        error("user 1000 \"KZ2X-16\"\n"),
        "user = \"KZ2X-16\": SSID out of range (0-15): 16"
    );
}

#[test]
fn a_users_address_keeps_its_ssid_and_a_callsign_alone_is_ssid_0() {
    let config = parse("user 1000 \"KZ2X-7\"\nuser 1001 \"KZ2X\"\n").unwrap();
    let users: Vec<(u32, station::Id)> =
        config.users.iter().map(|user| (user.uid.as_raw(), user.id)).collect();
    assert_eq!(users, [(1000, id("KZ2X-7")), (1001, id("KZ2X-0"))]);
}

#[test]
fn a_user_id_is_associated_once() {
    assert_eq!(error("user 1000 \"KZ2X\"\nuser 1000 \"N7LEM\"\n"), "user = \"1000\": named twice");
    assert_eq!(parse("user 1000 \"KZ2X\"\nuser 1001 \"KZ2X\"\n").unwrap().users.len(), 2);
}

#[test]
fn a_user_reads_as_it_is_configured() {
    let config = parse("user 1000 \"kz2x\"\nuser 1001 \"kz2x-7\"\n").unwrap();
    assert_eq!(config.users[0].to_string(), "user 1000 KZ2X");
    assert_eq!(config.users[1].to_string(), "user 1001 KZ2X-7");
}

#[test]
fn a_link_says_its_family_and_address() {
    let config = parse(DESIGN).unwrap();
    let links: Vec<String> =
        config.interfaces.iter().map(|interface| interface.addressing.to_string()).collect();
    assert_eq!(links, ["ax25 KZ2X-1 on vhf", "netrom KZ2X-2 alias KZNODE", "rose 3100123456"]);
    let bare = parse(&netrom("nr0", "KZ2X-2")).unwrap();
    assert_eq!(bare.interfaces[0].addressing.to_string(), "netrom KZ2X-2");
}

#[test]
fn a_neighbor_is_an_address_with_its_options() {
    let config =
        parse("neighbor \"kz2y-5\" { options { drop-first-datagram-octet; }; }\n").unwrap();
    let errata = BTreeSet::from([Erratum::DropFirstDatagramOctet]);
    assert_eq!(config.neighbors, Neighbors(BTreeMap::from([(id("KZ2Y-5"), errata)])));
}

#[test]
fn a_neighbor_with_no_options_block_has_no_options() {
    let config = parse("neighbor \"KZ2Y-5\"\nneighbor \"KZ2Z\" {}\n").unwrap();
    let expected =
        BTreeMap::from([(id("KZ2Y-5"), BTreeSet::new()), (id("KZ2Z-0"), BTreeSet::new())]);
    assert_eq!(config.neighbors, Neighbors(expected));
}

#[test]
fn an_options_block_with_nothing_in_it_gives_a_neighbor_no_options() {
    let config = parse("neighbor \"KZ2Y-5\" { options {}; }\n").unwrap();
    let expected = BTreeMap::from([(id("KZ2Y-5"), BTreeSet::new())]);
    assert_eq!(config.neighbors, Neighbors(expected));
}

#[test]
fn a_neighbor_that_is_not_a_string_is_refused() {
    assert_eq!(error("neighbor 5\n"), "neighbor = \"5\": expected a string");
}

#[test]
fn an_erratum_is_reproduced_toward_the_whole_address_that_names_it() {
    let config =
        parse("neighbor \"KZ2Y-5\" { options { drop-first-datagram-octet; }; }\n").unwrap();
    let reproduces =
        |address| config.neighbors.reproduces(Erratum::DropFirstDatagramOctet, id(address));
    assert!(reproduces("KZ2Y-5"));
    assert!(!reproduces("KZ2Y"), "another SSID of the same callsign");
    assert!(!reproduces("KZ2Y-6"), "another SSID of the same callsign");
}

#[test]
fn a_neighbor_is_named_once() {
    assert_eq!(
        error(
            "neighbor \"KZ2Y-5\"\nneighbor \"kz2y-5\" { options { drop-first-datagram-octet; }; }\n"
        ),
        "neighbor = \"KZ2Y-5\": named twice"
    );
}

#[test]
fn an_option_lsockemud_does_not_have_is_refused() {
    assert_eq!(
        error("neighbor \"KZ2Y-5\" { options { message-per-packet; }; }\n"),
        "neighbor KZ2Y-5 options = \"message-per-packet\": no such option"
    );
}

#[test]
fn a_neighbor_is_an_ax25_address() {
    assert_eq!(
        error("neighbor \"KZ2Y-16\"\n"),
        "neighbor = \"KZ2Y-16\": SSID out of range (0-15): 16"
    );
}

#[test]
fn a_neighbor_reads_as_it_is_configured() {
    let config = parse(DESIGN).unwrap();
    assert_eq!(config.neighbors.to_string(), "neighbor KZ2Y-5 drop-first-datagram-octet\n");
    let bare = parse("neighbor \"kz2z\"\n").unwrap();
    assert_eq!(bare.neighbors.to_string(), "neighbor KZ2Z\n");
}

fn configuration_like() -> impl Strategy<Value = String> {
    vec(
        prop_oneof![
            "(address|control|unix|socket|allow_routing_updates|#true|#false|interface|ax25|netrom|rose|port|id|alias|user|neighbor|options|drop-first-datagram-octet)",
            "\"[ -~]{0,12}\"",
            "\"[A-Z0-9]{1,6}(-[0-9]{1,2})?\"",
            "[0-9]{1,11}",
            Just("{".to_owned()),
            Just("}".to_owned()),
            Just(";".to_owned()),
            Just("\n".to_owned()),
            Just(" ".to_owned()),
            ".{0,3}",
        ],
        0..48,
    )
    .prop_map(|pieces| pieces.concat())
}

fn neighbors() -> impl Strategy<Value = Neighbors> {
    let errata = btree_set(Just(Erratum::DropFirstDatagramOctet), 0..=1);
    btree_map(any::<station::Id>(), errata, 0..8).prop_map(Neighbors)
}

fn addressing() -> impl Strategy<Value = Addressing> {
    let alias = "[A-Z0-9]{1,6}".prop_map(|alias| Alias::parse(&alias).unwrap());
    let digits = "[0-9]{10}".prop_map(|digits| digits.parse::<rose::Address>().unwrap());
    prop_oneof![
        ("[A-Za-z0-9_-]{1,32}", any::<station::Id>()).prop_map(|(port, id)| Addressing::Ax25 {
            port: port.parse::<port::Name>().unwrap(),
            id,
        }),
        (any::<station::Id>(), proptest::option::of(alias))
            .prop_map(|(id, alias)| Addressing::Netrom { id, alias }),
        digits.prop_map(|address| Addressing::Rose { address }),
    ]
}

fn interfaces() -> impl Strategy<Value = Vec<Interface>> {
    vec(addressing(), 0..5).prop_map(|addressings| {
        let mut interfaces: Vec<Interface> = Vec::new();
        for addressing in addressings {
            let address = addressing.address();
            if interfaces.iter().all(|known| known.addressing.address() != address) {
                let name = name(&format!("if{}", interfaces.len()));
                interfaces.push(Interface { name, addressing });
            }
        }
        interfaces
    })
}

pub(crate) fn configurations() -> impl Strategy<Value = Config> {
    let users = btree_map(0..u32::MAX, any::<station::Id>(), 0..4).prop_map(|users| {
        users.into_iter().map(|(uid, id)| User { uid: Uid::from_raw(uid), id }).collect::<Vec<_>>()
    });
    ("(?s).{1,12}", any::<bool>(), interfaces(), users, neighbors()).prop_map(
        |(socket, allow_routing_updates, interfaces, users, neighbors)| Config {
            socket: socket.into(),
            allow_routing_updates,
            interfaces,
            users,
            neighbors,
        },
    )
}

fn written(neighbors: &Neighbors) -> String {
    let block = |(address, errata): (&station::Id, &BTreeSet<Erratum>)| {
        let options: String = errata.iter().map(|erratum| format!("{erratum}; ")).collect();
        format!("neighbor \"{address}\" {{ options {{ {options}}}; }}\n")
    };
    neighbors.0.iter().map(block).collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_text_is_a_configuration_or_is_refused(text in configuration_like()) {
        let _ = parse(&text);
    }

    #[test]
    fn any_text_in_the_stanza_of_a_station_is_a_configuration_or_is_refused(
        text in configuration_like(),
    ) {
        let tnc = "tnc { address unix \"/run/packetd/sessions.sock\" }";
        let station = format!("station {{ id \"KZ2X\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }}\n{tnc}\nlsockemud {{\n{text}\n}}\n");
        let _ = parse_kdl_station_config(&station);
    }

    #[test]
    fn neighbors_are_read_as_they_are_written(neighbors in neighbors()) {
        prop_assert_eq!(parse(&written(&neighbors)).unwrap().neighbors, neighbors);
    }

    #[test]
    fn lsockemud_reads_in_its_stanza_what_stationd_read_in_the_stations(
        config in configurations(),
        control in "/[ -~]{1,12}",
    ) {
        let control = SocketPath::new(control).unwrap();
        let given = urf::service::stanza("lsockemud", &config.stanza(&control)).unwrap();
        prop_assert_eq!(Config::parse(&given), Ok(config));
        let read = socket_path(kdl_node(&given, "control").unwrap(), "control");
        prop_assert_eq!(read, Ok(control));
    }
}
