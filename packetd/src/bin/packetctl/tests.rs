// SPDX-License-Identifier: ISC

use packet_api::v1;

use super::file::{File, Refused};
use super::plan;

fn ax25(call: &str) -> Option<v1::ax25::Address> {
    Some(v1::ax25::Address {
        callsign: call.split('-').next().unwrap().to_owned(),
        ssid: ssid(call),
    })
}

fn ssid(call: &str) -> u32 {
    call.split('-').nth(1).map_or(0, |s| s.parse().unwrap())
}

fn x121(dnic: &str, number: &str) -> v1::rose::Address {
    v1::rose::Address { dnic: dnic.to_owned(), number: number.to_owned() }
}

const KZ2X: &str = r#"
packetd "unix:/run/packetd.sock"
netrom {
    callsign "KZ2X-1"
    alias "KZ2X"
    route "W2XYZ" port="vhf" quality=192 inp3=#true
}
rose {
    callsign "KZ2X-7"
    address "3100123456"
    address "3100123457"
    route "3100" mask=4 via="K2ABC-7" port="vhf"
}
arngll "KZ2X"
port "vhf" {
    callsign "KZ2X"
    digipeat "WIDE1-1" "RELAY"
}
"#;

#[test]
fn a_file_is_the_identity_configure_sends() {
    let file = File::parse(KZ2X).unwrap();
    assert_eq!(file.packetd.as_deref(), Some("unix:/run/packetd.sock"));
    assert_eq!(
        file.identity(),
        v1::ConfigureRequest {
            expected_generation: None,
            netrom: Some(v1::netrom::Node {
                callsign: ax25("KZ2X-1"),
                alias: Some(v1::netrom::Alias { alias: "KZ2X".to_owned() }),
            }),
            rose: Some(v1::rose::Node {
                callsign: ax25("KZ2X-7"),
                addresses: vec![x121("3100", "123456"), x121("3100", "123457")],
            }),
            arngll: Some(v1::arngll::Address { address: "KZ2X".to_owned() }),
            ports: vec![v1::PortIdentity {
                port: "vhf".to_owned(),
                digipeat: vec![ax25("WIDE1-1").unwrap(), ax25("RELAY").unwrap()],
                callsign: ax25("KZ2X"),
            }],
        }
    );
}

#[test]
fn a_file_is_the_static_routes_route_add_sends() {
    let file = File::parse(KZ2X).unwrap();
    assert_eq!(
        file.routes(),
        vec![
            v1::route_add_request::Protocol::Netrom(v1::netrom::Route {
                neighbour: ax25("W2XYZ"),
                port: "vhf".to_owned(),
                quality: 192,
                inp3: true,
            }),
            v1::route_add_request::Protocol::Rose(v1::rose::Route {
                prefix: Some(x121("3100", "000000")),
                digits: 4,
                neighbour: ax25("K2ABC-7"),
                port: "vhf".to_owned(),
            }),
        ]
    );
}

#[test]
fn a_digipeater_names_only_its_port() {
    let file =
        File::parse("port \"2m\" {\n    callsign \"N7LEM-1\"\n    digipeat \"WIDE1-1\"\n}\n")
            .unwrap();
    assert_eq!(
        file.identity(),
        v1::ConfigureRequest {
            ports: vec![v1::PortIdentity {
                port: "2m".to_owned(),
                digipeat: vec![ax25("WIDE1-1").unwrap()],
                callsign: ax25("N7LEM-1"),
            }],
            ..v1::ConfigureRequest::default()
        }
    );
    assert_eq!(file.routes(), vec![]);
}

#[test]
fn what_is_not_an_identity_is_refused_naming_it() {
    assert_eq!(
        File::parse("netrom {\n    alias \"KZ2X\"\n}\n").err(),
        Some(Refused::Missing { block: "netrom".into(), field: "callsign" })
    );
    assert_eq!(
        File::parse("netrom {\n    callsign \"KZ2X-16\"\n}\n").err(),
        Some(Refused::Invalid {
            block: "netrom".into(),
            field: "callsign",
            value: "KZ2X-16".into()
        })
    );
    assert_eq!(
        File::parse("node {\n    callsign \"KZ2X\"\n}\n").err(),
        Some(Refused::Unknown("node".into()))
    );
    assert_eq!(
        File::parse(
            "netrom {\n    callsign \"KZ2X\"\n    route \"W2XYZ\" port=\"vhf\" quality=300\n}\n"
        )
        .err(),
        Some(Refused::Invalid {
            block: "netrom route".into(),
            field: "quality",
            value: "300".into()
        })
    );
}

fn neighbour(call: &str, port: &str, locked: bool) -> v1::netrom::Neighbour {
    v1::netrom::Neighbour {
        node: ax25(call),
        port: port.to_owned(),
        quality: 192,
        locked,
        inp3: false,
    }
}

#[test]
fn apply_removes_the_static_routes_the_file_does_not_list_and_leaves_learned_ones() {
    let file = File::parse(KZ2X).unwrap();
    let tables = v1::RouteStatReply {
        destinations: Vec::new(),
        neighbours: vec![
            neighbour("W2XYZ", "vhf", true),
            neighbour("N7LEM", "vhf", true),
            neighbour("VK2DOT", "vhf", false),
        ],
        rose: vec![v1::rose::Route {
            prefix: Some(x121("5050", "000000")),
            digits: 4,
            neighbour: ax25("VK2DOT-7"),
            port: "vhf".to_owned(),
        }],
    };
    assert_eq!(
        plan::stale(&tables, &file.routes()),
        vec![
            v1::route_remove_request::Protocol::Netrom(v1::netrom::Route {
                neighbour: ax25("N7LEM"),
                port: "vhf".to_owned(),
                quality: 192,
                inp3: false,
            }),
            v1::route_remove_request::Protocol::Rose(v1::rose::Route {
                prefix: Some(x121("5050", "000000")),
                digits: 4,
                neighbour: ax25("VK2DOT-7"),
                port: "vhf".to_owned(),
            }),
        ]
    );
}

#[test]
fn check_says_what_apply_sends() {
    let file = File::parse(KZ2X).unwrap();
    assert_eq!(
        plan::describe(&file.identity(), &file.routes()),
        "netrom node KZ2X-1 alias KZ2X\n\
         rose node KZ2X-7 at 3100-123456 3100-123457\n\
         arngll KZ2X\n\
         port vhf callsign KZ2X digipeat WIDE1-1 RELAY\n\
         netrom route W2XYZ port vhf quality 192 inp3\n\
         rose route 3100 mask 4 via K2ABC-7 port vhf\n"
    );
}
