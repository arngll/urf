// SPDX-License-Identifier: ISC

use super::*;
use crate::types::rose;
use packet_api::HamAddress;

fn id(s: &str) -> station::Id {
    station::Id::parse(s).unwrap()
}

fn port(n: u16) -> port::Num {
    port::Num::new(n).unwrap()
}

fn station(callsign: &str, ssid: u32) -> Station {
    Station { callsign: callsign.to_owned(), ssid }
}

fn at(callsign: &str, ssid: u32) -> Address {
    Address { address: Some(address::Address::Station(station(callsign, ssid))) }
}

#[test]
fn a_station_id_puts_its_callsign_and_ssid_on_the_wire() {
    assert_eq!(Station::from(&id("VK2DOT-5")), station("VK2DOT", 5));
    assert_eq!(Station::from(&id("N7LEM")), station("N7LEM", 0));
}

#[test]
fn a_station_the_engine_names_reads_back_as_a_station_id() {
    assert_eq!(station::Id::try_from(&station("VK2DOT", 5)).unwrap(), id("VK2DOT-5"));
    assert_eq!(station::Id::try_from(&station("N7LEM", 0)).unwrap(), id("N7LEM"));
}

#[test]
fn an_ssid_out_of_range_is_reported_rather_than_truncated() {
    assert_eq!(
        station::Id::try_from(&station("N7LEM", 16)).unwrap_err(),
        station::WireError::Ssid(16)
    );
    assert_eq!(
        station::Id::try_from(&station("N7LEM", 16)).unwrap_err().to_string(),
        "SSID 16 is out of range (0-15)"
    );
}

#[test]
fn a_callsign_that_is_not_one_is_reported_with_what_the_engine_said() {
    assert_eq!(
        station::Id::try_from(&station("TOOLONGCALL", 0)).unwrap_err(),
        station::WireError::NotAStation {
            callsign: "TOOLONGCALL".to_owned(),
            source: station::Error::TooLong("TOOLONGCALL".to_owned()),
        }
    );
}

#[test]
fn an_address_the_engine_leaves_unset_is_reported_absent() {
    assert_eq!(
        transport::Address::try_from(&Address { address: None }).unwrap_err(),
        Error::Absent("address")
    );
}

#[test]
fn an_ax25_call_names_its_port_its_digipeaters_and_where_it_is_placed_from() {
    let endpoint = transport::Endpoint::Ax25 {
        port: Some(crate::types::port::Name::parse("udp0").unwrap()),
        dst: id("VK2DOT"),
        via: vec![id("N1CALL"), id("N2CALL-2")],
        src: id("N7LEM-1"),
    };
    assert_eq!(
        Endpoint::from(&endpoint),
        Endpoint {
            endpoint: Some(endpoint::Endpoint::Ax25(Ax25Endpoint {
                dst: Some(station("VK2DOT", 0)),
                src: Some(station("N7LEM", 1)),
                via: vec![station("N1CALL", 0), station("N2CALL", 2)],
                port: Some("udp0".to_owned()),
                paclen: None,
                report_outstanding: false,
            })),
        }
    );
}

#[test]
fn a_netrom_call_names_the_node_and_the_operator_it_is_opened_for() {
    let endpoint = transport::Endpoint::Netrom { dst: id("VK2DOT"), user: id("N7LEM") };
    assert_eq!(
        Endpoint::from(&endpoint),
        Endpoint {
            endpoint: Some(endpoint::Endpoint::Netrom(NetromEndpoint {
                dst: Some(station("VK2DOT", 0)),
                user: Some(station("N7LEM", 0)),
            })),
        }
    );
}

#[test]
fn a_rose_call_names_the_number_the_operator_and_the_callsign_it_calls_there() {
    let endpoint = transport::Endpoint::Rose {
        dst: rose::Address::parse("2043651001").unwrap(),
        user: id("N7LEM"),
        called: None,
    };
    assert_eq!(
        Endpoint::from(&endpoint),
        Endpoint {
            endpoint: Some(endpoint::Endpoint::Rose(RoseEndpoint {
                dst: Some(X121 { address: "2043651001".to_owned() }),
                user: Some(station("N7LEM", 0)),
                called: None,
            })),
        }
    );
    let to_a_callsign = transport::Endpoint::Rose {
        dst: rose::Address::parse("2043651001").unwrap(),
        user: id("N7LEM"),
        called: Some(id("VK2DOT-9")),
    };
    assert_eq!(
        Endpoint::from(&to_a_callsign),
        Endpoint {
            endpoint: Some(endpoint::Endpoint::Rose(RoseEndpoint {
                dst: Some(X121 { address: "2043651001".to_owned() }),
                user: Some(station("N7LEM", 0)),
                called: Some(station("VK2DOT", 9)),
            })),
        }
    );
}

#[test]
fn a_failure_says_why_and_keeps_what_the_engine_added() {
    let failed = Failed {
        reason: FailureReason::NoRoute as i32,
        detail: "nothing heard from VK2DOT".to_owned(),
    };
    assert_eq!(
        EngineError::from(&failed),
        EngineError::Failed("no route: nothing heard from VK2DOT".to_owned())
    );
}

#[test]
fn every_failure_reason_reads_as_something_an_operator_can_act_on() {
    let text = |reason: FailureReason| match EngineError::from(&Failed {
        reason: reason as i32,
        detail: String::new(),
    }) {
        EngineError::Failed(text) => text,
        other => panic!("expected a failure, got {other:?}"),
    };
    assert_eq!(text(FailureReason::NoRoute), "no route");
    assert_eq!(text(FailureReason::Refused), "refused");
    assert_eq!(text(FailureReason::Timeout), "timed out");
    assert_eq!(text(FailureReason::Busy), "busy");
    assert_eq!(text(FailureReason::NoSuchPort), "no such port");
    assert_eq!(text(FailureReason::NotSupported), "the engine does not speak that protocol");
    assert_eq!(text(FailureReason::NoSuchListener), "the listener is gone");
    assert_eq!(text(FailureReason::AlreadyLinked), "already linked to that station");
    assert_eq!(text(FailureReason::EngineFull), "the engine has no room for another link");
    assert_eq!(text(FailureReason::Unspecified), "refused without a reason");
}

#[test]
fn what_a_circuit_is_spoken_over_is_its_protocol_and_none_is_refused() {
    let spoken_as = |protocol: Protocol| {
        spoken(&Established { protocol: protocol as i32, ..Default::default() })
    };
    assert_eq!(spoken_as(Protocol::Ax25).unwrap(), transport::Protocol::Ax25);
    assert_eq!(spoken_as(Protocol::Netrom).unwrap(), transport::Protocol::Netrom);
    assert_eq!(spoken_as(Protocol::Inp3).unwrap(), transport::Protocol::Inp3);
    assert_eq!(spoken_as(Protocol::Rose).unwrap(), transport::Protocol::Rose);
    assert_eq!(spoken_as(Protocol::Unspecified).unwrap_err(), Error::NoProtocol);
}

#[test]
fn an_established_circuit_reports_what_the_caller_dialled() {
    let established = Established {
        circuit_id: 7,
        protocol: Protocol::Ax25 as i32,
        port: Some("vhf1".to_owned()),
        remote: Some(at("VK2DOT", 0)),
        local: Some(at("LEMBBS", 0)),
        user: None,
        authenticated: false,
        local_echo: false,
    };
    let info = Info::try_from(&established).unwrap();
    assert_eq!(info.user, None);
    assert_eq!(info.remote, transport::Address::Station(id("VK2DOT")));
    assert_eq!(info.local, transport::Address::Station(id("LEMBBS")));
    assert_eq!(info.protocol, transport::Protocol::Ax25);
    assert_eq!(info.port.as_deref(), Some("vhf1"));
    assert_eq!(info.circuit, CircuitId(7));
}

#[test]
fn a_rose_call_arrives_with_the_numbers_at_each_end() {
    let number = |digits: &str| Address {
        address: Some(address::Address::X121(X121 { address: digits.to_owned() })),
    };
    let established = Established {
        circuit_id: 9,
        protocol: Protocol::Rose as i32,
        port: None,
        remote: Some(number("2080110001")),
        local: Some(number("2043651001")),
        user: Some(station("VK2DOT", 5)),
        authenticated: false,
        local_echo: false,
    };
    let info = Info::try_from(&established).unwrap();
    assert_eq!(info.user, Some(id("VK2DOT-5")));
    assert_eq!(info.remote, transport::Address::X121(rose::Address::parse("2080110001").unwrap()));
    assert_eq!(info.local, transport::Address::X121(rose::Address::parse("2043651001").unwrap()));
    assert_eq!(info.protocol, transport::Protocol::Rose);
    assert_eq!(info.port, None);
}

#[test]
fn a_terminal_circuit_names_its_sockets_and_the_callsign_that_logged_in() {
    let socket = |text: &str| Address {
        address: Some(address::Address::Socket(packet_api::Socket { address: text.to_owned() })),
    };
    for (wire, protocol) in [
        (Protocol::Telnet, transport::Protocol::Telnet),
        (Protocol::Ssh, transport::Protocol::Ssh),
        (Protocol::Sftp, transport::Protocol::Sftp),
    ] {
        let established = Established {
            circuit_id: 3,
            protocol: wire as i32,
            port: None,
            remote: Some(socket("192.0.2.7:40522")),
            local: Some(socket("[::]:8010")),
            user: Some(station("K1ABC", 0)),
            authenticated: false,
            local_echo: false,
        };
        let info = Info::try_from(&established).unwrap();
        assert_eq!(info.protocol, protocol);
        assert_eq!(info.remote, transport::Address::Socket("192.0.2.7:40522".parse().unwrap()));
        assert_eq!(info.local, transport::Address::Socket("[::]:8010".parse().unwrap()));
        assert_eq!(info.user, Some(id("K1ABC")));
    }
    let established = Established {
        circuit_id: 3,
        protocol: Protocol::Telnet as i32,
        port: None,
        remote: Some(socket("not a socket")),
        local: Some(socket("[::]:8010")),
        user: Some(station("K1ABC", 0)),
        authenticated: false,
        local_echo: false,
    };
    assert_eq!(
        Info::try_from(&established).unwrap_err().to_string(),
        "\"not a socket\" is not a socket address"
    );
}

#[test]
fn a_circuit_bound_to_no_port_reports_none() {
    let established = Established {
        circuit_id: 7,
        protocol: Protocol::Netrom as i32,
        port: None,
        remote: Some(at("VK2DOT", 0)),
        local: Some(at("N7LEM", 0)),
        user: None,
        authenticated: false,
        local_echo: false,
    };
    let info = Info::try_from(&established).unwrap();
    assert_eq!(info.port, None);
    assert_eq!(info.protocol, transport::Protocol::Netrom);
}

#[test]
fn a_circuit_that_names_no_caller_is_an_error() {
    let established = Established {
        circuit_id: 7,
        protocol: Protocol::Ax25 as i32,
        port: None,
        remote: None,
        local: Some(at("N7LEM", 0)),
        user: None,
        authenticated: false,
        local_echo: false,
    };
    assert_eq!(Info::try_from(&established).unwrap_err(), Error::Absent("caller"));
}

#[test]
fn the_routing_tables_read_back_in_urfs_terms_and_drop_what_they_cannot_name() {
    let reply = RoutesReply {
        destinations: vec![
            packet_api::Destination {
                station: Some(station("VK3XYZ", 0)),
                alias: Some(packet_api::Alias { alias: "MELB".into() }),
                neighbor: Some(station("VK2DOT", 2)),
                quality: 192,
                obsolescence: 6,
                port: "vhf0".to_owned(),
                hops: None,
                rtt_ms: None,
            },
            packet_api::Destination {
                station: Some(station("VK4QQQ", 0)),
                alias: Some(packet_api::Alias { alias: String::new() }),
                neighbor: Some(station("VK2DOT", 2)),
                quality: 250,
                obsolescence: 0,
                port: "vhf0".to_owned(),
                hops: Some(2),
                rtt_ms: Some(1230),
            },
            packet_api::Destination {
                station: Some(station("VK2ABC", 0)),
                alias: Some(packet_api::Alias { alias: String::new() }),
                neighbor: Some(station("VK2DOT", 2)),
                quality: 0,
                obsolescence: 6,
                port: "vhf0".to_owned(),
                hops: None,
                rtt_ms: None,
            },
        ],
        neighbors: vec![
            packet_api::Neighbor {
                station: Some(station("VK2DOT", 2)),
                port: "vhf0".to_owned(),
                quality: 192,
                locked: true,
            },
            packet_api::Neighbor {
                station: None,
                port: "vhf0".to_owned(),
                quality: 192,
                locked: false,
            },
        ],
    };
    assert_eq!(
        tables(&reply),
        routing::Tables {
            destinations: vec![
                routing::Destination {
                    station: id("VK3XYZ"),
                    alias: Some(netrom::Alias::parse("MELB").unwrap()),
                    neighbor: id("VK2DOT-2"),
                    quality: routing::Quality::new(192).unwrap(),
                    word: routing::Word::Netrom { obsolescence: 6 },
                    port: crate::types::port::Name::parse("vhf0").unwrap(),
                },
                routing::Destination {
                    station: id("VK4QQQ"),
                    alias: None,
                    neighbor: id("VK2DOT-2"),
                    quality: routing::Quality::new(250).unwrap(),
                    word: routing::Word::Inp3 {
                        hops: 2,
                        rtt: std::time::Duration::from_millis(1230),
                    },
                    port: crate::types::port::Name::parse("vhf0").unwrap(),
                },
            ],
            neighbors: vec![routing::Neighbor {
                station: id("VK2DOT-2"),
                port: crate::types::port::Name::parse("vhf0").unwrap(),
                quality: routing::Quality::new(192).unwrap(),
                locked: true,
            }],
        }
    );
}

#[test]
fn an_inp3_route_says_both_its_hops_and_its_time_or_is_not_one() {
    let route = |hops: Option<u32>, rtt_ms: Option<u32>| packet_api::Destination {
        station: Some(station("VK4QQQ", 0)),
        alias: None,
        neighbor: Some(station("VK2DOT", 2)),
        quality: 250,
        obsolescence: 0,
        port: "vhf0".to_owned(),
        hops,
        rtt_ms,
    };
    assert_eq!(
        routing::Destination::try_from(&route(Some(2), None)).unwrap_err(),
        Error::Absent("round trip time")
    );
    assert_eq!(
        routing::Destination::try_from(&route(None, Some(1230))).unwrap_err(),
        Error::Absent("hops")
    );
    assert_eq!(
        routing::Destination::try_from(&route(Some(300), Some(1230))).unwrap_err(),
        Error::Hops(300)
    );
}

#[test]
fn every_address_family_the_engine_names_has_a_parsed_form() {
    let x121 =
        Address { address: Some(address::Address::X121(X121 { address: "2043651001".into() })) };
    assert_eq!(
        transport::Address::try_from(&x121).unwrap(),
        transport::Address::X121(rose::Address::parse("2043651001").unwrap())
    );
    assert_eq!(
        transport::Address::try_from(&at("VK2DOT", 7)).unwrap(),
        transport::Address::Station(id("VK2DOT-7"))
    );
    let bad = Address { address: Some(address::Address::X121(X121 { address: "12".into() })) };
    assert_eq!(
        transport::Address::try_from(&bad).unwrap_err().to_string(),
        "\"12\" is not an X.121 address: ROSE address must be 10 digits, got 2"
    );
}

#[test]
fn the_engines_status_reads_back_in_urfs_terms_and_drops_what_it_cannot_name() {
    let reply = StatusReply {
        listeners: vec![
            packet_api::ListenerStatus {
                listener: 1,
                protocol: Protocol::Ax25 as i32,
                address: Some(at("N7LEM", 0)),
                ports: vec!["vhf0".to_owned(), "vhf1".to_owned()],
                backlog: 4,
                pending: 1,
            },
            packet_api::ListenerStatus {
                listener: 2,
                protocol: Protocol::Rose as i32,
                address: None,
                ports: Vec::new(),
                backlog: 4,
                pending: 0,
            },
            packet_api::ListenerStatus {
                listener: 3,
                protocol: Protocol::Unspecified as i32,
                address: None,
                ports: Vec::new(),
                backlog: 4,
                pending: 0,
            },
        ],
        circuits: vec![
            packet_api::CircuitStatus {
                circuit_id: 7,
                protocol: Protocol::Ax25 as i32,
                remote: Some(at("VK2DOT", 2)),
                local: Some(at("N7LEM", 0)),
                port: Some("vhf0".to_owned()),
                opened_unix_ms: 1_800_000_000_000,
                inbound: true,
                user: None,
            },
            packet_api::CircuitStatus {
                circuit_id: 8,
                protocol: Protocol::Netrom as i32,
                remote: None,
                local: Some(at("N7LEM", 0)),
                port: None,
                opened_unix_ms: 1_800_000_000_000,
                inbound: false,
                user: Some(station("VK2DOT", 5)),
            },
        ],
    };
    assert_eq!(
        status(&reply),
        transport::Status {
            listeners: vec![
                transport::ListenerStatus {
                    protocol: transport::Protocol::Ax25,
                    address: Some(transport::Address::Station(id("N7LEM"))),
                    ports: vec![
                        crate::types::port::Name::parse("vhf0").unwrap(),
                        crate::types::port::Name::parse("vhf1").unwrap()
                    ],
                    backlog: 4,
                    pending: 1,
                },
                transport::ListenerStatus {
                    protocol: transport::Protocol::Rose,
                    address: None,
                    ports: Vec::new(),
                    backlog: 4,
                    pending: 0,
                },
            ],
            circuits: vec![transport::CircuitStatus {
                circuit: CircuitId(7),
                protocol: transport::Protocol::Ax25,
                remote: transport::Address::Station(id("VK2DOT-2")),
                local: transport::Address::Station(id("N7LEM")),
                user: None,
                port: Some(crate::types::port::Name::parse("vhf0").unwrap()),
                opened: jiff::Timestamp::from_millisecond(1_800_000_000_000).unwrap(),
                inbound: true,
            }],
        }
    );
}

#[test]
fn a_received_datagram_has_its_addressing_port_payload_and_time() {
    let ui = packet_api::Message {
        port: "vhf0".to_owned(),
        addressing: Some(message::Addressing::Ax25(packet_api::Ax25Datagram {
            src: Some(station("W1AW", 0)),
            dst: Some(station("APRS", 0)),
            via: vec![station("WIDE1", 1)],
            pid: Some(0xF0),
        })),
        payload: b"!4200.00N/07200.00W#".to_vec(),
        at_unix_ms: 1_800_000_000_000,
    };
    assert_eq!(
        Datagram::try_from(&ui).unwrap(),
        Datagram::Ui {
            port: crate::types::port::Name::parse("vhf0").unwrap(),
            src: id("W1AW"),
            dst: id("APRS"),
            via: vec![id("WIDE1-1")],
            pid: 0xF0,
            payload: bytes::Bytes::from_static(b"!4200.00N/07200.00W#"),
            at: jiff::Timestamp::from_millisecond(1_800_000_000_000).unwrap(),
        }
    );
    let unsaid = packet_api::Message {
        addressing: Some(message::Addressing::Ax25(packet_api::Ax25Datagram {
            src: Some(station("W1AW", 0)),
            dst: Some(station("NODES", 0)),
            via: Vec::new(),
            pid: None,
        })),
        ..ui.clone()
    };
    assert_eq!(Datagram::try_from(&unsaid).unwrap_err(), Error::Absent("PID"));
    let not_a_byte = packet_api::Message {
        addressing: Some(message::Addressing::Ax25(packet_api::Ax25Datagram {
            src: Some(station("W1AW", 0)),
            dst: Some(station("NODES", 0)),
            via: Vec::new(),
            pid: Some(0x100),
        })),
        ..ui.clone()
    };
    assert_eq!(Datagram::try_from(&not_a_byte).unwrap_err(), Error::Pid(0x100));
    let unrepresentable = packet_api::Message { at_unix_ms: i64::MAX, ..ui.clone() };
    assert_eq!(
        Datagram::try_from(&unrepresentable).unwrap_err().to_string(),
        "the engine named a time urf cannot represent: 9223372036854775807"
    );
    let arngll = packet_api::Message {
        port: "vhf1".to_owned(),
        addressing: Some(message::Addressing::Arngll(packet_api::ArngllDatagram {
            src: Some(HamAddress { address: "N7LEM/1".into() }),
            dst: Some(HamAddress { address: "VK2DOT".into() }),
            relay: None,
            direction: packet_api::Direction::Unspecified as i32,
        })),
        payload: b"hi".to_vec(),
        at_unix_ms: 1_800_000_000_000,
    };
    assert_eq!(
        Datagram::try_from(&arngll).unwrap(),
        Datagram::Arngll {
            port: crate::types::port::Name::parse("vhf1").unwrap(),
            src: arngll::Address::parse("N7LEM/1").unwrap(),
            dst: arngll::Address::parse("VK2DOT").unwrap(),
            relay: None,
            payload: bytes::Bytes::from_static(b"hi"),
            at: jiff::Timestamp::from_millisecond(1_800_000_000_000).unwrap(),
        }
    );
    let unaddressed = packet_api::Message { addressing: None, ..ui };
    assert_eq!(Datagram::try_from(&unaddressed).unwrap_err(), Error::Absent("addressing"));
}

#[test]
fn an_arngll_message_names_its_relay_and_which_way_it_was_going() {
    let through = |direction: i32| packet_api::Message {
        port: "vhf1".to_owned(),
        addressing: Some(message::Addressing::Arngll(packet_api::ArngllDatagram {
            src: Some(HamAddress { address: "N7LEM".into() }),
            dst: Some(HamAddress { address: "VK2DOT".into() }),
            relay: Some(HamAddress { address: "VK3XX".into() }),
            direction,
        })),
        payload: b"hi".to_vec(),
        at_unix_ms: 1_800_000_000_000,
    };
    let sent_on = Datagram::try_from(&through(packet_api::Direction::Outbound as i32)).unwrap();
    assert_eq!(
        sent_on,
        Datagram::Arngll {
            port: crate::types::port::Name::parse("vhf1").unwrap(),
            src: arngll::Address::parse("N7LEM").unwrap(),
            dst: arngll::Address::parse("VK2DOT").unwrap(),
            relay: Some((arngll::Address::parse("VK3XX").unwrap(), arngll::Direction::Outbound)),
            payload: bytes::Bytes::from_static(b"hi"),
            at: jiff::Timestamp::from_millisecond(1_800_000_000_000).unwrap(),
        }
    );
    let Datagram::Arngll { relay, .. } =
        Datagram::try_from(&through(packet_api::Direction::Inbound as i32)).unwrap()
    else {
        panic!("an ARNGLL datagram");
    };
    assert_eq!(relay.map(|(_, direction)| direction), Some(arngll::Direction::Inbound));
    assert_eq!(
        Datagram::try_from(&through(packet_api::Direction::Unspecified as i32)).unwrap_err(),
        Error::Absent("direction")
    );
    assert_eq!(Datagram::try_from(&through(7)).unwrap_err(), Error::Direction(7));
}

#[test]
fn a_monitored_frame_is_the_bytes_the_port_the_direction_and_the_time() {
    let heard = MonitoredFrame {
        port: "vhf1".to_owned(),
        src: Some(station("VK2DOT", 0)),
        dst: Some(station("N7LEM", 0)),
        via: Vec::new(),
        frame: vec![0x9c, 0x6e, 0x98, 0x8a, 0x9a, 0x40, 0x60],
        at_unix_ms: 1_800_000_000_500,
        transmitted: false,
        protocol: packet_api::FrameProtocol::Ax25 as i32,
        modulus: packet_api::Modulus::Unspecified as i32,
        ..Default::default()
    };
    assert_eq!(
        MonitorFrame::try_from(&heard).unwrap(),
        MonitorFrame {
            port: crate::types::port::Name::parse("vhf1").unwrap(),
            direction: Direction::Rx,
            raw: bytes::Bytes::from_static(&[0x9c, 0x6e, 0x98, 0x8a, 0x9a, 0x40, 0x60]),
            timestamp: jiff::Timestamp::from_millisecond(1_800_000_000_500).unwrap(),
        }
    );
}

#[test]
fn urf_numbers_the_ports_by_the_order_the_engine_reports_them() {
    let wire = |name: &str, station| packet_api::Port {
        name: name.into(),
        station,
        modem: "tw".into(),
        channel: name.into(),
    };
    let reply = PortsReply {
        ports: vec![
            wire("70cm", Some(packet_api::Station { callsign: "N7LEM".into(), ssid: 2 })),
            wire("2m", None),
            wire("bad", Some(packet_api::Station { callsign: "not a call".into(), ssid: 0 })),
        ],
    };
    let described = |num: u16, name: &str, station: Option<&str>| transport::Port {
        name: port::Name::parse(name).unwrap(),
        num: port(num),
        station: station.map(|s| station::Id::parse(s).unwrap()),
        modem: "tw".into(),
        channel: name.into(),
    };
    assert_eq!(
        offered(&reply),
        BTreeMap::from([
            (port(1), described(1, "70cm", Some("N7LEM-2"))),
            (port(2), described(2, "2m", None)),
            (port(3), described(3, "bad", None)),
        ]),
        "the first port the engine reports is port 1, whatever it is called"
    );
    assert_eq!(offered(&PortsReply { ports: Vec::new() }), BTreeMap::new());
}

proptest::proptest! {
    #[test]
    fn an_offered_port_name_reaches_the_wire_unchanged(name in "[A-Za-z0-9_-]{1,32}") {
        let ports = offered(&PortsReply {
            ports: vec![packet_api::Port {
                name: name.clone(), station: None, modem: "tw".into(), channel: "ch0".into(),
            }],
        });
        let named = transport::named(&ports, port(1)).unwrap();
        proptest::prop_assert_eq!(named.to_string(), name.clone());
        proptest::prop_assert_eq!(transport::numbered(&ports, named), Some(port(1)));
        let endpoint = transport::Endpoint::Ax25 {
            port: Some(named.to_owned()),
            src: station::Id::parse("N7LEM").unwrap(),
            dst: station::Id::parse("VK2DOT").unwrap(),
            via: Vec::new(),
        };
        proptest::prop_assert_eq!(Endpoint::from(&endpoint), Endpoint {
            endpoint: Some(endpoint::Endpoint::Ax25(Ax25Endpoint {
                src: Some(station("N7LEM", 0)), dst: Some(station("VK2DOT", 0)),
                via: Vec::new(), port: Some(name), paclen: None, report_outstanding: false,
            })),
        });
    }
}

#[test]
fn an_arrival_says_whether_the_caller_proved_the_callsign() {
    let telnet = |authenticated| Established {
        circuit_id: 3,
        protocol: Protocol::Telnet as i32,
        port: None,
        remote: Some(Address {
            address: Some(address::Address::Socket(packet_api::Socket {
                address: "127.0.0.1:40000".to_owned(),
            })),
        }),
        local: Some(Address {
            address: Some(address::Address::Socket(packet_api::Socket {
                address: "127.0.0.1:8010".to_owned(),
            })),
        }),
        user: Some(station("K1ABC", 0)),
        authenticated,
        local_echo: false,
    };
    assert!(Info::try_from(&telnet(true)).unwrap().authenticated);
    assert!(!Info::try_from(&telnet(false)).unwrap().authenticated);
}

mod notice_properties {
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_reset_loss_or_close_crosses_and_comes_back(reason in 1i32..=5, detail in ".{0,12}") {
            let reset = packet_api::Reset { reason: 1, detail: detail.clone() };
            prop_assert_eq!(packet_api::Reset::from(crate::circuit::Reset::try_from(&reset).unwrap()), reset);
            let loss = packet_api::Loss { reason: reason.min(4), detail: detail.clone() };
            prop_assert_eq!(packet_api::Loss::from(crate::circuit::Loss::try_from(&loss).unwrap()), loss);
            let close = packet_api::Close { reason, detail };
            prop_assert_eq!(packet_api::Close::from(crate::circuit::Close::try_from(&close).unwrap()), close);
        }

        #[test]
        fn any_reset_loss_or_close_is_one_or_is_refused(reason in any::<i32>(), detail in any::<String>()) {
            let reset = packet_api::Reset { reason, detail: detail.clone() };
            if let Ok(read) = crate::circuit::Reset::try_from(&reset) {
                prop_assert_eq!(packet_api::Reset::from(read), reset);
            }
            let loss = packet_api::Loss { reason, detail: detail.clone() };
            if let Ok(read) = crate::circuit::Loss::try_from(&loss) {
                prop_assert_eq!(packet_api::Loss::from(read), loss);
            }
            let close = packet_api::Close { reason, detail };
            if let Ok(read) = crate::circuit::Close::try_from(&close) {
                prop_assert_eq!(packet_api::Close::from(read), close);
            }
        }
    }
}
