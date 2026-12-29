// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use proptest::prelude::*;
use urf::interface::Name;
use urf::port;
use urf::station::testing::id;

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
            name: Name::parse("ax0").unwrap(),
            tap: false,
            link: Link::Ax25(Ax25 {
                port: "vhf".parse::<port::Name>().unwrap(),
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

fn ax25_of(interfaces: &str) -> Ax25 {
    let config = parse(interfaces).unwrap();
    let Link::Ax25(ax25) = &config.interfaces[0].link else { panic!("AX.25") };
    ax25.clone()
}

#[test]
fn an_ax25_interfaces_mtu_is_what_its_longest_path_leaves_of_the_ports_paclen() {
    assert_eq!(ax25_of(AX0).mtu(239), Ok(225));
    let direct = AX0.replace("via \"RELAY-1\" \"RELAY-2\"", "");
    assert_eq!(ax25_of(&direct).mtu(239), Ok(239));
    let another = AX0.replace(
        "neighbor \"W1AW-5\" mode=\"vc\"",
        "neighbor \"W1AW-5\" {\n            via \"R-1\" \"R-2\" \"R-3\"\n        }",
    );
    assert_eq!(ax25_of(&another).mtu(239), Ok(218));
}

#[test]
fn a_path_that_leaves_less_than_ipv4s_least_mtu_is_refused_by_neighbor_and_path() {
    let ax25 = ax25_of(AX0);
    assert_eq!(ax25.mtu(82), Ok(68));
    assert_eq!(
        ax25.mtu(81).unwrap_err().to_string(),
        "interface ax25 neighbor via = \"RELAY-1 RELAY-2\": the path to N7LEM-1 leaves 67 of the \
         81 octets that port vhf carries, and IPv4 needs 68"
    );
}

#[test]
fn an_interface_name_longer_than_fifteen_bytes_is_refused() {
    let long = AX0.replace("\"ax0\"", "\"ax0123456789abcd\"");
    assert_eq!(
        error(&long),
        "interface = \"ax0123456789abcd\": expected a name of 1 to 15 octets, with no '/', ':' or space, and not . or .."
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
fn a_name_the_kernel_refuses_is_refused() {
    let named = AX0.replacen("\"ax0\"", "\"ax:0\"", 1);
    assert_eq!(
        error(&named),
        "interface = \"ax:0\": expected a name of 1 to 15 octets, with no '/', ':' or space, and not . or .."
    );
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
        name: Name::parse("nr0").unwrap(),
        tap: false,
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

const RS0: &str = r#"interface "rs0" {
    rose {
        address "2403110100"
        host "44.0.2.20" "2403110200"
    }
}
"#;

fn x121(digits: &str) -> urf::rose::Address {
    digits.parse().unwrap()
}

#[test]
fn the_designs_rose_interface_parses() {
    let expected = vec![Interface {
        name: Name::parse("rs0").unwrap(),
        tap: false,
        link: Link::Rose(Rose {
            address: x121("2403110100"),
            hosts: BTreeMap::from([(Ipv4Addr::new(44, 0, 2, 20), x121("2403110200"))]),
        }),
    }];
    assert_eq!(parse(RS0).unwrap().interfaces, expected);
}

#[test]
fn a_rose_host_named_twice_is_refused() {
    let twice = RS0.replace(
        "host \"44.0.2.20\" \"2403110200\"",
        "host \"44.0.2.20\" \"2403110200\"\n        host \"44.0.2.20\" \"2403110300\"",
    );
    assert_eq!(error(&twice), "interface rose host = \"44.0.2.20\": named twice");
}

#[test]
fn a_bad_x121_address_is_refused() {
    let short = RS0.replace("address \"2403110100\"", "address \"24031101\"");
    assert_eq!(
        error(&short),
        "interface rose address = \"24031101\": ROSE address must be 10 digits, got 8"
    );
    let host = RS0.replace("\"2403110200\"", "\"240311\"");
    assert_eq!(
        error(&host),
        "interface rose host = \"240311\": ROSE address must be 10 digits, got 6"
    );
}

const AR4: &str = r#"interface "ar4" {
    arngll {
        port "uhf"
        address "KZ2X"
        family "ipv4"
        neighbor "W1AW" relay="K1RLY"
    }
}
"#;

const AR6: &str = r#"interface "ar6" {
    arngll {
        port "uhf"
        address "KZ2X"
        family "ipv6"
        encapsulation "6lowpan"
    }
}
"#;

fn ham(text: &str) -> urf::arngll::Address {
    urf::arngll::Address::parse(text).unwrap()
}

fn kz2x_identifier() -> urf::arngll::Eui64 {
    urf::arngll::Eui64::from([0x02, 0x48, 0xED, 0xFF, 0xFE, 0x96, 0x00, 0x00])
}

#[test]
fn an_ipv6_interface_whose_address_has_no_eui64_form_is_refused() {
    let long = AR6.replace("\"KZ2X\"", "\"VI2BMARC50-X\"");
    assert_eq!(
        error(&long),
        "interface arngll address = \"VI2BMARC50-X\": has no ARNCE EUI-64 form, which IPv6 needs"
    );
    let ipv4 = AR4.replace("\"KZ2X\"", "\"VI2BMARC50-X\"");
    assert!(parse(&ipv4).is_ok());
}

#[test]
fn the_designs_arngll_interfaces_parse() {
    let uhf = "uhf".parse::<port::Name>().unwrap();
    let expected = vec![
        Interface {
            name: Name::parse("ar4").unwrap(),
            tap: false,
            link: Link::Arngll(Arngll {
                port: uhf.clone(),
                address: ham("KZ2X"),
                family: Family::Ipv4,
                neighbors: BTreeMap::from([(ham("W1AW"), ham("K1RLY"))]),
            }),
        },
        Interface {
            name: Name::parse("ar6").unwrap(),
            tap: false,
            link: Link::Arngll(Arngll {
                port: uhf,
                address: ham("KZ2X"),
                family: Family::Ipv6 {
                    encapsulation: Encapsulation::Sixlowpan,
                    identifier: kz2x_identifier(),
                },
                neighbors: BTreeMap::new(),
            }),
        },
    ];
    assert_eq!(parse(&format!("{AR4}{AR6}")).unwrap().interfaces, expected);
}

#[test]
fn ipv6_goes_by_6lowpan_unless_the_interface_says_plain() {
    let unsaid = AR6.replace("        encapsulation \"6lowpan\"\n", "");
    let Link::Arngll(arngll) = &parse(&unsaid).unwrap().interfaces[0].link else {
        panic!("ARNGLL")
    };
    assert_eq!(
        arngll.family,
        Family::Ipv6 { encapsulation: Encapsulation::Sixlowpan, identifier: kz2x_identifier() }
    );
    let plain = AR6.replace("\"6lowpan\"", "\"plain\"");
    let Link::Arngll(arngll) = &parse(&plain).unwrap().interfaces[0].link else { panic!("ARNGLL") };
    assert_eq!(
        arngll.family,
        Family::Ipv6 { encapsulation: Encapsulation::Plain, identifier: kz2x_identifier() }
    );
}

#[test]
fn what_an_arngll_interface_cannot_be_is_refused() {
    let ipx = AR4.replace("\"ipv4\"", "\"ipx\"");
    assert_eq!(error(&ipx), "interface arngll family = \"ipx\": expected ipv4 or ipv6");
    let encapsulated =
        AR4.replace("family \"ipv4\"", "family \"ipv4\"\n        encapsulation \"plain\"");
    assert_eq!(
        error(&encapsulated),
        "interface arngll encapsulation = \"plain\": only an ipv6 interface has one"
    );
    let relayless = AR4.replace(" relay=\"K1RLY\"", "");
    assert_eq!(error(&relayless), "missing interface arngll neighbor relay");
    let twice = AR4.replace(
        "neighbor \"W1AW\" relay=\"K1RLY\"",
        "neighbor \"W1AW\" relay=\"K1RLY\"\n        neighbor \"W1AW\" relay=\"K2RLY\"",
    );
    assert_eq!(error(&twice), "interface arngll neighbor = \"W1AW\": named twice");
}

#[test]
fn two_arngll_interfaces_of_one_family_at_one_address_on_one_port_are_refused() {
    let again = AR4.replace("\"ar4\"", "\"ar5\"");
    assert_eq!(
        error(&format!("{AR4}{again}")),
        "interface arngll address = \"KZ2X\": has an interface of that family on port uhf already"
    );
    assert_eq!(parse(&format!("{AR4}{AR6}")).unwrap().interfaces.len(), 2);
}

#[test]
fn tap_true_makes_the_device_a_tap_device() {
    let tapped = AR4.replace("interface \"ar4\" {\n", "interface \"ar4\" {\n    tap #true\n");
    assert!(parse(&tapped).unwrap().interfaces[0].tap);
    assert!(!parse(AR4).unwrap().interfaces[0].tap);
    let worded = AR4.replace("interface \"ar4\" {\n", "interface \"ar4\" {\n    tap \"yes\"\n");
    assert!(parse(&worded).is_err());
}

fn setting() -> impl Strategy<Value = String> {
    let name = "(port|id|mode|neighbor|via|arp|host|address|family|encapsulation|[a-z]{1,6})";
    let value = prop_oneof![
        "\"(44\\.0\\.0\\.[0-9]{1,3}|KZ2X-7|W1AW|K1RLY|vhf|2403110100)\"",
        "\"(ipv4|ipv6|6lowpan|plain|vc|datagram)\"",
        "(mode|relay|via)=\"(vc|datagram|K1RLY|[ -!#-Z]{0,8})\"",
        "\"[ -!#-Z]{0,12}\"",
        "[0-9]{1,11}",
        "#(true|false|null)",
    ];
    (name, proptest::collection::vec(value, 0..4))
        .prop_map(|(name, values)| format!("{name} {}\n", values.join(" ")))
}

fn interface_like() -> impl Strategy<Value = String> {
    let link = prop::sample::select(vec!["ax25", "netrom", "rose", "arngll", "tap", "x"]);
    ("[a-z0-9:/ ]{0,16}", link, proptest::collection::vec(setting(), 0..6)).prop_map(
        |(name, link, settings)| {
            format!("interface \"{name}\" {{\n{link} {{\n{}}}\n}}\n", settings.concat())
        },
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_text_is_a_configuration_or_is_refused(
        text in prop_oneof![
            4 => proptest::collection::vec(interface_like(), 0..3).prop_map(|some| some.concat()),
            1 => any::<String>(),
        ],
    ) {
        let _ = Config::parse(&text);
        let _ = parse(&text);
    }
}
