// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use urf::types::port;
use urf::types::station::testing::id;

use super::*;

const DAEMON: &str = "daemon {\n    address unix \"/run/packetd/sessions.sock\"\n}\n";

fn parse(interfaces: &str) -> Result<Config, urf::kdl::Error> {
    Config::parse(&format!("{DAEMON}{interfaces}"))
}

fn error(interfaces: &str) -> String {
    parse(interfaces).unwrap_err().to_string()
}

const AX0: &str = r#"interface "ax0" {
    ax25 {
        port "vhf"
        id "KZ2X-7"
        mode "datagram"
        neighbor "W1AW-5" mode="vc"
        neighbor "N7LEM-1" {
            via "RELAY-1" "RELAY-2"
        }
        arp "44.0.0.9" "K1ABC-4"
    }
}
"#;

#[test]
fn the_designs_ax25_interface_parses() {
    let config = parse(AX0).unwrap();
    let neighbors = BTreeMap::from([
        (id("W1AW-5"), Neighbor { mode: Some(Mode::Vc), via: Path::new(vec![]).unwrap() }),
        (
            id("N7LEM-1"),
            Neighbor { mode: None, via: Path::new(vec![id("RELAY-1"), id("RELAY-2")]).unwrap() },
        ),
    ]);
    let expected = Config {
        telemetry: false,
        daemon: urf::dial::Address::Unix("/run/packetd/sessions.sock".into()),
        interfaces: vec![Interface {
            name: Name::new("ax0").unwrap(),
            link: Link::Ax25(Ax25 {
                port: port::Name::parse("vhf").unwrap(),
                id: id("KZ2X-7"),
                mode: Mode::Datagram,
                neighbors,
                arp: BTreeMap::from([(Ipv4Addr::new(44, 0, 0, 9), id("K1ABC-4"))]),
            }),
        }],
    };
    assert_eq!(config, expected);
}

#[test]
fn a_neighbor_without_a_mode_takes_the_interfaces() {
    let config = parse(AX0).unwrap();
    let Link::Ax25(ax25) = &config.interfaces[0].link else { panic!("AX.25") };
    assert_eq!(ax25.mode_to(id("N7LEM-1")), Mode::Datagram);
    assert_eq!(ax25.mode_to(id("W1AW-5")), Mode::Vc);
    assert_eq!(ax25.mode_to(id("K1ABC-4")), Mode::Datagram);
}

#[test]
fn an_interface_name_longer_than_fifteen_bytes_is_refused() {
    let long = AX0.replace("\"ax0\"", "\"ax0123456789abcd\"");
    assert_eq!(
        error(&long),
        "interface = \"ax0123456789abcd\": expected a device name of 1 to 15 bytes, with no '/', ':' or space, and not . or .."
    );
}

#[test]
fn two_interfaces_of_one_name_are_refused() {
    assert_eq!(error(&format!("{AX0}{AX0}")), "interface = \"ax0\": named twice");
}

#[test]
fn two_ax25_interfaces_on_one_port_are_refused() {
    let ax1 = AX0.replace("\"ax0\"", "\"ax1\"").replace("KZ2X-7", "KZ2X-8");
    assert_eq!(
        error(&format!("{AX0}{ax1}")),
        "interface ax25 port = \"vhf\": carries an AX.25 interface already"
    );
    let uhf = ax1.replace("\"vhf\"", "\"uhf\"");
    assert_eq!(parse(&format!("{AX0}{uhf}")).unwrap().interfaces.len(), 2);
}

#[test]
fn a_neighbor_named_twice_is_refused() {
    let twice = AX0.replace("neighbor \"N7LEM-1\"", "neighbor \"W1AW-5\"");
    assert_eq!(error(&twice), "interface ax25 neighbor = \"W1AW-5\": named twice");
}

#[test]
fn more_than_eight_digipeaters_are_refused() {
    let nine = AX0.replace(
        "via \"RELAY-1\" \"RELAY-2\"",
        "via \"R-1\" \"R-2\" \"R-3\" \"R-4\" \"R-5\" \"R-6\" \"R-7\" \"R-8\" \"R-9\"",
    );
    assert_eq!(
        error(&nine),
        "interface ax25 neighbor via = \"R-1 R-2 R-3 R-4 R-5 R-6 R-7 R-8 R-9\": expected at most 8 digipeaters"
    );
}

#[test]
fn an_arp_entry_for_an_address_twice_is_refused() {
    let twice = AX0.replace(
        "arp \"44.0.0.9\" \"K1ABC-4\"",
        "arp \"44.0.0.9\" \"K1ABC-4\"\n        arp \"44.0.0.9\" \"W1AW\"",
    );
    assert_eq!(error(&twice), "interface ax25 arp = \"44.0.0.9\": named twice");
}

#[test]
fn a_rose_arngll_or_tap_interface_is_not_offered_yet() {
    for block in ["rose {\n    }", "arngll {\n    }", "tap #true"] {
        let other = format!("interface \"x0\" {{\n    {block}\n}}\n");
        assert!(error(&other).starts_with("configuration does not match the schema"), "{block}");
    }
}

#[test]
fn a_name_the_kernel_refuses_is_refused() {
    for bad in ["ax:0", ".", "..", "a/x", "a x", ""] {
        assert_eq!(Name::new(bad), None, "{bad:?}");
    }
    assert_eq!(Name::new("ax.0").map(|name| name.to_string()), Some("ax.0".to_owned()));
}

#[test]
fn telemetry_is_off_unless_the_daemon_turns_it_on() {
    assert!(!Config::parse(DAEMON).unwrap().telemetry);
    let on = "daemon {\n    address unix \"/run/packetd/sessions.sock\"\n    telemetry #true\n}\n";
    assert!(Config::parse(on).unwrap().telemetry);
}

const NR0: &str = r#"interface "nr0" {
    netrom {
        id "KZ2X"
        host "44.0.1.9" "K1ABC-4"
    }
}
"#;

#[test]
fn the_designs_netrom_interface_parses() {
    let expected = vec![Interface {
        name: Name::new("nr0").unwrap(),
        link: Link::Netrom(Netrom {
            id: id("KZ2X"),
            hosts: BTreeMap::from([(Ipv4Addr::new(44, 0, 1, 9), id("K1ABC-4"))]),
        }),
    }];
    assert_eq!(parse(NR0).unwrap().interfaces, expected);
}

#[test]
fn an_ax25_interface_without_a_port_is_refused() {
    let portless = AX0.replace("        port \"vhf\"\n", "");
    assert_eq!(error(&portless), "missing interface ax25 port");
}

#[test]
fn a_netrom_host_named_twice_is_refused() {
    let twice = NR0.replace(
        "host \"44.0.1.9\" \"K1ABC-4\"",
        "host \"44.0.1.9\" \"K1ABC-4\"\n        host \"44.0.1.9\" \"W1AW\"",
    );
    assert_eq!(error(&twice), "interface netrom host = \"44.0.1.9\": named twice");
}

#[test]
fn an_interface_names_one_link() {
    let both = AX0.replace("    ax25 {", "    netrom {\n        id \"KZ2X\"\n    }\n    ax25 {");
    assert_eq!(error(&both), "interface = \"ax0\": names more than one link");
    let neither = "interface \"x0\" {\n}\n";
    assert_eq!(error(neither), "interface = \"x0\": names no link");
}
