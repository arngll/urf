// SPDX-License-Identifier: ISC

use packet_api::v1;
use v1::route_add_request::Protocol as Add;

use crate::config::Config;

fn config(kdl: &str) -> Config {
    crate::config::parse_kdl_station_config(&format!("station {{ id \"N7LEM\" }}\n{kdl}"))
        .unwrap()
        .into_config()
}

fn ax25(callsign: &str, ssid: u32) -> Option<v1::ax25::Address> {
    Some(v1::ax25::Address { callsign: callsign.into(), ssid })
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
    callsign "N7LEM"
    address "3100555123"
    route "3100" via="VK2DOT" port="vhf"
}
arngll { address "N7LEM" }
port "vhf" {
    callsign "N7LEM-1"
    digipeat "RELAY"
}
"#,
    ))
    .unwrap();
    assert_eq!(
        identity.configure(),
        &v1::ConfigureRequest {
            expected_generation: None,
            netrom: Some(v1::netrom::Node {
                callsign: ax25("N7LEM", 3),
                alias: Some(v1::netrom::Alias { alias: "LEMNOD".into() }),
            }),
            rose: Some(v1::rose::Node {
                callsign: ax25("N7LEM", 0),
                addresses: vec![v1::rose::Address { dnic: "3100".into(), number: "555123".into() }],
            }),
            arngll: Some(v1::arngll::Address { address: "N7LEM".into() }),
            ports: vec![v1::PortIdentity {
                port: "vhf".into(),
                digipeat: vec![v1::ax25::Address { callsign: "RELAY".into(), ssid: 0 }],
                callsign: ax25("N7LEM", 1),
            }],
        }
    );
    assert_eq!(
        identity.routes(),
        [
            Add::Netrom(v1::netrom::Route {
                neighbour: ax25("VK2DOT", 0),
                port: "vhf".into(),
                quality: 200,
                inp3: true,
            }),
            Add::Rose(v1::rose::Route {
                prefix: Some(v1::rose::Address { dnic: "3100".into(), number: "000000".into() }),
                digits: 4,
                neighbour: ax25("VK2DOT", 0),
                port: "vhf".into(),
            }),
        ]
    );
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
    let station = super::identity(&config(NETROM)).unwrap();
    let packetctl = crate::packet::identity::File::parse(NETROM).unwrap().identity;
    let configure = v1::ConfigureRequest {
        netrom: Some(v1::netrom::Node {
            callsign: ax25("N7LEM", 3),
            alias: Some(v1::netrom::Alias { alias: "LEMNOD".into() }),
        }),
        ..v1::ConfigureRequest::default()
    };
    let routes = [Add::Netrom(v1::netrom::Route {
        neighbour: ax25("VK2DOT", 0),
        port: "vhf".into(),
        quality: 200,
        inp3: false,
    })];
    assert_eq!(
        (station.configure(), station.routes()),
        (&configure, &routes[..]),
    );
    assert_eq!((packetctl.configure(), packetctl.routes()), (&configure, &routes[..]));
}

#[test]
fn a_netrom_block_without_an_alias_gives_the_node_none() {
    let identity = super::identity(&config("netrom {\n    id \"N7LEM-3\"\n}\n")).unwrap();
    assert_eq!(
        identity.configure().netrom,
        Some(v1::netrom::Node { callsign: ax25("N7LEM", 3), alias: None })
    );
}
