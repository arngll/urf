// SPDX-License-Identifier: ISC

use super::*;

fn ax25(callsign: &str, ssid: u32) -> Option<v1::ax25::Address> {
    Some(v1::ax25::Address { callsign: callsign.into(), ssid })
}

#[test]
fn a_locked_route_the_configuration_does_not_name_is_stale() {
    let kept = v1::netrom::Route {
        neighbour: ax25("VK2DOT", 0),
        port: "vhf".into(),
        quality: 200,
        inp3: false,
    };
    let neighbour = |callsign: &str, locked: bool| v1::netrom::Neighbour {
        node: ax25(callsign, 0),
        port: "vhf".into(),
        quality: 100,
        locked,
        ..Default::default()
    };
    let tables = v1::RouteStatReply {
        neighbours: vec![
            neighbour("VK2DOT", true),
            neighbour("G8BPQ", true),
            neighbour("W1AW", false),
        ],
        ..Default::default()
    };
    assert_eq!(
        stale(&tables, &[Add::Netrom(kept)]),
        [Remove::Netrom(v1::netrom::Route {
            neighbour: ax25("G8BPQ", 0),
            port: "vhf".into(),
            quality: 100,
            inp3: false,
        })]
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
    callsign "KZ2X-7"
    address "3100123456"
    address "3100123457"
    route "3100" mask=4 via="K2ABC-7" port="vhf"
}
arngll {
    address "KZ2X"
}
port "vhf" {
    callsign "KZ2X"
    digipeat "WIDE1-1" "RELAY"
}
"#;

fn x121(dnic: &str, number: &str) -> v1::rose::Address {
    v1::rose::Address { dnic: dnic.into(), number: number.into() }
}

#[test]
fn a_packetctl_file_is_where_packetd_is_and_the_identity_and_routes_it_names() {
    let file = File::parse(KZ2X).unwrap();
    assert_eq!(file.packetd, Some(crate::dial::Address::Unix("/run/packetd.sock".into())));
    assert_eq!(
        file.identity.configure(),
        &v1::ConfigureRequest {
            expected_generation: None,
            netrom: Some(v1::netrom::Node {
                callsign: ax25("KZ2X", 1),
                alias: Some(v1::netrom::Alias { alias: "KZ2X".into() }),
            }),
            rose: Some(v1::rose::Node {
                callsign: ax25("KZ2X", 7),
                addresses: vec![x121("3100", "123456"), x121("3100", "123457")],
            }),
            arngll: Some(v1::arngll::Address { address: "KZ2X".into() }),
            ports: vec![v1::PortIdentity {
                port: "vhf".into(),
                digipeat: vec![
                    v1::ax25::Address { callsign: "WIDE1".into(), ssid: 1 },
                    v1::ax25::Address { callsign: "RELAY".into(), ssid: 0 },
                ],
                callsign: ax25("KZ2X", 0),
            }],
        }
    );
    assert_eq!(
        file.identity.routes(),
        [
            Add::Netrom(v1::netrom::Route {
                neighbour: ax25("W2XYZ", 0),
                port: "vhf".into(),
                quality: 192,
                inp3: true,
            }),
            Add::Rose(v1::rose::Route {
                prefix: Some(x121("3100", "000000")),
                digits: 4,
                neighbour: ax25("K2ABC", 7),
                port: "vhf".into(),
            }),
        ]
    );
}

#[test]
fn a_digipeaters_packetctl_file_names_only_its_port() {
    let file =
        File::parse("port \"2m\" {\n    callsign \"N7LEM-1\"\n    digipeat \"WIDE1-1\"\n}\n")
            .unwrap();
    assert_eq!(file.packetd, None);
    assert_eq!(
        file.identity.configure(),
        &v1::ConfigureRequest {
            ports: vec![v1::PortIdentity {
                port: "2m".into(),
                digipeat: vec![v1::ax25::Address { callsign: "WIDE1".into(), ssid: 1 }],
                callsign: ax25("N7LEM", 1),
            }],
            ..v1::ConfigureRequest::default()
        }
    );
    assert_eq!(file.identity.routes(), []);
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
        "invalid value for netrom route: '300' (a quality is 0 to 255)"
    );
    assert_eq!(refused("netrom {"), "not KDL: Failed to parse KDL document");
    assert_eq!(refused("arngll {\n}\n"), "missing required parameter: arngll address");
    assert_eq!(
        refused("netrom {\n    callsign \"KZ2X\"\n}\n"),
        "configuration does not match the schema:\n  line 2: unknown key \"callsign\" in netrom"
    );
    assert_eq!(
        refused("arngll \"KZ2X\"\n"),
        "configuration does not match the schema:\n  \
         line 1: \"arngll\" at the top level takes no values, got 1\n  \
         line 1: \"arngll\" at the top level takes a block"
    );
}
