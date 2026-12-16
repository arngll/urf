// SPDX-License-Identifier: ISC

use packet_api::v0 as v1;
use proptest::prelude::*;

use bytes::Bytes;
use urf_protocol::ax25::{
    ControlField, Final, Modulus, Pid, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};

use super::{
    ClientPid, Decoded, Direction, Heard, Layer3, Malformed, MonitorEvent, Observed, layer3,
};
use crate::transport::Endpoint;
use crate::types::ax25::{Frame, Hop};
use crate::types::circuit::{Close, Reason};
use crate::types::{arngll, netrom, port, rose, station};
use urf_protocol::netrom::Opcode;

fn ax25(callsign: &str, ssid: u32) -> v1::ax25::Address {
    v1::ax25::Address { callsign: callsign.to_owned(), ssid }
}

fn refused<T: std::fmt::Debug>(converted: Result<T, Malformed>) -> String {
    converted.unwrap_err().to_string()
}

#[test]
fn a_station_crosses_as_its_callsign_and_ssid() {
    let id = station::Id::parse("VK2DOT-5").unwrap();
    assert_eq!(v1::ax25::Address::from(id), ax25("VK2DOT", 5));
    assert_eq!(station::Id::try_from(&ax25("VK2DOT", 5)), Ok(id));
}

#[test]
fn a_callsign_in_lower_case_is_folded_to_upper() {
    assert_eq!(
        station::Id::try_from(&ax25("vk2dot", 0)),
        Ok(station::Id::parse("VK2DOT").unwrap())
    );
}

#[test]
fn a_callsign_is_one_to_six_letters_and_digits() {
    assert_eq!(station::Id::try_from(&ax25("K", 0)), Ok(station::Id::parse("K").unwrap()));
    assert_eq!(refused(station::Id::try_from(&ax25("", 0))), "callsign: callsign is empty");
    assert_eq!(
        refused(station::Id::try_from(&ax25("VK2DOTX", 0))),
        "callsign: callsign base too long (max 6 characters): VK2DOTX"
    );
    assert_eq!(
        refused(station::Id::try_from(&ax25("VK2-OT", 0))),
        "callsign: invalid character in callsign: -"
    );
}

#[test]
fn an_ssid_is_zero_to_fifteen() {
    assert_eq!(
        station::Id::try_from(&ax25("N7LEM", 15)),
        Ok(station::Id::parse("N7LEM-15").unwrap())
    );
    assert_eq!(refused(station::Id::try_from(&ax25("N7LEM", 16))), "ssid: 16 is not 0 to 15");
    assert_eq!(
        refused(station::Id::try_from(&ax25("N7LEM", 4_294_967_295))),
        "ssid: 4294967295 is not 0 to 15"
    );
}

#[test]
fn a_malformed_field_is_named() {
    assert_eq!(station::Id::try_from(&ax25("N7LEM", 16)).unwrap_err().field(), "ssid");
    assert_eq!(station::Id::try_from(&ax25("", 0)).unwrap_err().field(), "callsign");
}

fn alias(text: &str) -> v1::netrom::Alias {
    v1::netrom::Alias { alias: text.to_owned() }
}

#[test]
fn an_alias_crosses_unpadded() {
    let lemhub = netrom::Alias::parse("LEMHUB").unwrap();
    assert_eq!(v1::netrom::Alias::from(lemhub), alias("LEMHUB"));
    assert_eq!(netrom::Alias::try_from(&alias("lemhub")), Ok(lemhub));
}

#[test]
fn an_alias_is_one_to_six_bytes_from_space_to_z_and_trailing_spaces_are_padding() {
    assert_eq!(netrom::Alias::try_from(&alias("BBS   ")), netrom::Alias::try_from(&alias("BBS")));
    assert_eq!(netrom::Alias::try_from(&alias("#A z")).map(|a| a.to_string()), Ok("#A Z".into()));
    assert_eq!(refused(netrom::Alias::try_from(&alias(""))), "alias: \"\" is not an alias");
    assert_eq!(
        refused(netrom::Alias::try_from(&alias("      "))),
        "alias: \"      \" is not an alias"
    );
    assert_eq!(
        refused(netrom::Alias::try_from(&alias("LEMHUBX"))),
        "alias: \"LEMHUBX\" is not an alias"
    );
    assert_eq!(refused(netrom::Alias::try_from(&alias("A{"))), "alias: \"A{\" is not an alias");
}

fn x121(dnic: &str, number: &str) -> v1::rose::Address {
    v1::rose::Address { dnic: dnic.to_owned(), number: number.to_owned() }
}

#[test]
fn an_x121_address_crosses_as_its_dnic_and_national_number() {
    let address = rose::Address::parse("3100555123").unwrap();
    assert_eq!(v1::rose::Address::from(address), x121("3100", "555123"));
    assert_eq!(rose::Address::try_from(&x121("3100", "555123")), Ok(address));
}

#[test]
fn a_dnic_is_four_digits_and_a_national_number_six() {
    assert_eq!(
        refused(rose::Address::try_from(&x121("310", "555123"))),
        "dnic: \"310\" is not 4 digits"
    );
    assert_eq!(
        refused(rose::Address::try_from(&x121("3100", "5551234"))),
        "number: \"5551234\" is not 6 digits"
    );
    assert_eq!(
        refused(rose::Address::try_from(&x121("31a0", "555123"))),
        "dnic: \"31a0\" is not 4 digits"
    );
    assert_eq!(
        refused(rose::Address::try_from(&x121("3100", "555-23"))),
        "number: \"555-23\" is not 6 digits"
    );
}

fn ham64(text: &str) -> v1::arngll::Address {
    v1::arngll::Address { address: text.to_owned() }
}

#[test]
fn a_ham64_address_crosses_as_its_text() {
    let address = arngll::Address::parse("N7LEM/1").unwrap();
    assert_eq!(v1::arngll::Address::from(address), ham64("N7LEM/1"));
    assert_eq!(arngll::Address::try_from(&ham64("n7lem/1")), Ok(address));
}

#[test]
fn a_ham64_address_is_one_to_twelve_of_its_alphabet() {
    assert_eq!(refused(arngll::Address::try_from(&ham64(""))), "address: HAM-64 address is empty");
    assert_eq!(
        refused(arngll::Address::try_from(&ham64("ABCDEFGHIJKLM"))),
        "address: HAM-64 address too long (max 12 characters): ABCDEFGHIJKLM"
    );
    assert_eq!(
        refused(arngll::Address::try_from(&ham64("N7LEM.1"))),
        "address: HAM-64 address has a character outside its alphabet: '.'"
    );
}

#[test]
fn a_client_may_use_any_pid_but_the_implementations_own() {
    assert_eq!(ClientPid::try_from(0xF0).map(u32::from), Ok(0xF0));
    assert_eq!(ClientPid::try_from(0x00).map(u32::from), Ok(0x00));
    assert_eq!(ClientPid::try_from(0xFF).map(u32::from), Ok(0xFF));
    assert_eq!(refused(ClientPid::try_from(0x01)), "pid: 0x01 is the implementation's (ROSE)");
    assert_eq!(
        refused(ClientPid::try_from(0x08)),
        "pid: 0x08 is the implementation's (segmentation)"
    );
    assert_eq!(refused(ClientPid::try_from(0xCF)), "pid: 0xCF is the implementation's (NET/ROM)");
    assert_eq!(refused(ClientPid::try_from(0x100)), "pid: 256 is not 0 to 255");
}

fn id(s: &str) -> station::Id {
    station::Id::parse(s).unwrap()
}

fn seq(n: u8, modulus: Modulus) -> Seq {
    Seq::new(n, modulus).unwrap()
}

fn v1_frame(
    src: &str,
    dst: &str,
    via: &[(&str, bool)],
    command: bool,
    kind: v1::ax25::control::Kind,
) -> v1::ax25::Frame {
    v1::ax25::Frame {
        destination: Some(id(dst).into()),
        source: Some(id(src).into()),
        via: via
            .iter()
            .map(|&(call, repeated)| v1::ax25::Digipeater {
                address: Some(id(call).into()),
                repeated,
            })
            .collect(),
        command,
        control: Some(v1::ax25::Control { kind: Some(kind) }),
        modulus: v1::ax25::Modulus::Unspecified.into(),
        pid: None,
        info: Vec::new(),
    }
}

fn v1_ui(src: &str, dst: &str, via: &[(&str, bool)], info: &[u8]) -> v1::ax25::Frame {
    let kind = v1::ax25::control::Kind::U(v1::ax25::Unnumbered {
        kind: v1::ax25::unnumbered::Kind::Ui.into(),
        poll_final: false,
    });
    v1::ax25::Frame { pid: Some(0xF0), info: info.to_vec(), ..v1_frame(src, dst, via, true, kind) }
}

fn v1_i(
    modulus: v1::ax25::Modulus,
    src: &str,
    dst: &str,
    ns: u8,
    nr: u8,
    info: &[u8],
) -> v1::ax25::Frame {
    let kind = v1::ax25::control::Kind::I(v1::ax25::Information {
        ns: ns.into(),
        nr: nr.into(),
        poll: false,
    });
    v1::ax25::Frame {
        pid: Some(0xF0),
        info: info.to_vec(),
        modulus: modulus.into(),
        ..v1_frame(src, dst, &[], true, kind)
    }
}

fn v1_s(
    command: bool,
    kind: v1::ax25::supervisory::Kind,
    nr: u8,
    poll_final: bool,
) -> v1::ax25::Frame {
    let kind = v1::ax25::control::Kind::S(v1::ax25::Supervisory {
        kind: kind.into(),
        nr: nr.into(),
        poll_final,
    });
    v1::ax25::Frame {
        modulus: v1::ax25::Modulus::Modulus8.into(),
        ..v1_frame("KZ2X", "W1AW", &[], command, kind)
    }
}

fn v1_sabm(src: &str, dst: &str) -> v1::ax25::Frame {
    let kind = v1::ax25::control::Kind::U(v1::ax25::Unnumbered {
        kind: v1::ax25::unnumbered::Kind::Sabm.into(),
        poll_final: true,
    });
    v1_frame(src, dst, &[], true, kind)
}

fn heard(frame: &v1::ax25::Frame) -> Frame {
    Frame::try_from(frame).unwrap()
}

#[test]
fn a_heard_frame_is_what_packetd_read_of_it_and_crosses_back() {
    let seen = v1_ui("W1AW", "APRS", &[("RELAY", true), ("WIDE2-1", false)], b"hi");
    let frame = heard(&seen);
    assert_eq!(
        frame,
        Frame {
            src: id("W1AW"),
            dst: id("APRS"),
            via: vec![
                Hop { id: id("RELAY"), repeated: true },
                Hop { id: id("WIDE2-1"), repeated: false }
            ],
            control: ControlField::U {
                kind: UnnumberedKind::Ui,
                poll_final: PollFinal::Poll(Poll::NoPoll)
            },
            pid: Some(Pid::NoLayer3),
            info: Bytes::from_static(b"hi"),
        }
    );
    assert_eq!(v1::ax25::Frame::from(&frame), seen);
    let sabm = heard(&v1_sabm("KZ2X", "W1AW"));
    assert_eq!(
        (sabm.control, sabm.pid, sabm.info.clone()),
        (
            ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) },
            None,
            Bytes::new()
        )
    );
    assert_eq!(v1::ax25::Frame::from(&sabm), v1_sabm("KZ2X", "W1AW"));
}

#[test]
fn an_i_frame_is_numbered_under_the_modulus_packetd_says() {
    let seen = v1_i(v1::ax25::Modulus::Modulus128, "KZ2X", "W1AW", 100, 5, b"good morning");
    let frame = heard(&seen);
    assert_eq!(
        frame.control,
        ControlField::I {
            ns: seq(100, Modulus::Mod128),
            nr: seq(5, Modulus::Mod128),
            poll: Poll::NoPoll
        }
    );
    assert_eq!(v1::ax25::Frame::from(&frame), seen);
    let seen = v1_i(v1::ax25::Modulus::Modulus8, "KZ2X", "W1AW", 2, 5, b"good morning");
    assert_eq!(
        heard(&seen).control,
        ControlField::I {
            ns: seq(2, Modulus::Mod8),
            nr: seq(5, Modulus::Mod8),
            poll: Poll::NoPoll
        }
    );
    assert_eq!(v1::ax25::Frame::from(&heard(&seen)), seen);
}

#[test]
fn an_i_or_s_frame_under_no_modulus_is_malformed() {
    let unsaid = v1_i(v1::ax25::Modulus::Unspecified, "KZ2X", "W1AW", 2, 5, b"good morning");
    assert_eq!(refused(Frame::try_from(&unsaid)), "modulus: is absent");
    let mut rr = v1_s(true, v1::ax25::supervisory::Kind::Rr, 3, false);
    rr.modulus = v1::ax25::Modulus::Unspecified.into();
    assert_eq!(refused(Frame::try_from(&rr)), "modulus: is absent");
}

#[test]
fn a_sequence_number_beyond_the_modulus_is_malformed() {
    let seen = v1_i(v1::ax25::Modulus::Modulus8, "KZ2X", "W1AW", 9, 5, b"");
    assert_eq!(refused(Frame::try_from(&seen)), "control.i.ns: 9 is not under modulus 8");
    let mut seen = v1_i(v1::ax25::Modulus::Modulus128, "KZ2X", "W1AW", 1, 0, b"");
    seen.control = Some(v1::ax25::Control {
        kind: Some(v1::ax25::control::Kind::I(v1::ax25::Information {
            ns: 1,
            nr: 300,
            poll: false,
        })),
    });
    assert_eq!(refused(Frame::try_from(&seen)), "control.i.nr: 300 is not under modulus 128");
    let seen = v1_s(true, v1::ax25::supervisory::Kind::Rr, 8, false);
    assert_eq!(refused(Frame::try_from(&seen)), "control.s.nr: 8 is not under modulus 8");
}

#[test]
fn a_supervisory_frame_is_a_command_or_a_response_by_the_command_bit() {
    let rr = heard(&v1_s(true, v1::ax25::supervisory::Kind::Rr, 3, true));
    assert_eq!(
        rr.control,
        ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: seq(3, Modulus::Mod8),
            poll_final: PollFinal::Poll(Poll::Poll)
        }
    );
    let rej = heard(&v1_s(false, v1::ax25::supervisory::Kind::Rej, 3, true));
    assert_eq!(
        rej.control,
        ControlField::S {
            kind: SupervisoryKind::Rej,
            nr: seq(3, Modulus::Mod8),
            poll_final: PollFinal::Final(Final::Final)
        }
    );
    let back = v1::ax25::Frame::from(&rej);
    assert_eq!((back.command, back.modulus), (false, i32::from(v1::ax25::Modulus::Modulus8)));
}

#[test]
fn a_frame_missing_a_field_names_it() {
    let mut uncontrolled = v1_ui("W1AW", "APRS", &[], b"hi");
    uncontrolled.control = None;
    assert_eq!(refused(Frame::try_from(&uncontrolled)), "control: is absent");
    let mut unaddressed = v1_ui("W1AW", "APRS", &[], b"hi");
    unaddressed.source = None;
    assert_eq!(refused(Frame::try_from(&unaddressed)), "source: is absent");
    let mut unaddressed = v1_ui("W1AW", "APRS", &[], b"hi");
    unaddressed.destination = None;
    assert_eq!(refused(Frame::try_from(&unaddressed)), "destination: is absent");
    let mut unrouted = v1_ui("W1AW", "APRS", &[("RELAY", true)], b"hi");
    unrouted.via[0].address = None;
    assert_eq!(refused(Frame::try_from(&unrouted)), "via: is absent");
    let mut unkinded = v1_s(true, v1::ax25::supervisory::Kind::Unspecified, 3, false);
    assert_eq!(refused(Frame::try_from(&unkinded)), "control.s.kind: is absent");
    unkinded.control = Some(v1::ax25::Control {
        kind: Some(v1::ax25::control::Kind::U(v1::ax25::Unnumbered {
            kind: v1::ax25::unnumbered::Kind::Unspecified.into(),
            poll_final: false,
        })),
    });
    assert_eq!(refused(Frame::try_from(&unkinded)), "control.u.kind: is absent");
    let mut wide = v1_ui("W1AW", "APRS", &[], b"hi");
    wide.pid = Some(256);
    assert_eq!(refused(Frame::try_from(&wide)), "pid: 256 is not 0 to 255");
    let mut lower = v1_ui("W1AW", "APRS", &[], b"hi");
    lower.source = Some(ax25("", 0));
    assert_eq!(refused(Frame::try_from(&lower)), "callsign: callsign is empty");
}

#[test]
fn the_frame_type_is_the_control_field_with_the_pid_and_length_where_there_is_information() {
    assert_eq!(heard(&v1_ui("W1AW", "APRS", &[], b"hello\r")).frame_type(), "UI pid=F0 len=6");
    let i = v1_i(v1::ax25::Modulus::Modulus8, "KZ2X", "W1AW", 2, 5, b"good morning");
    assert_eq!(heard(&i).frame_type(), "I s2 r5 pid=F0 len=12");
    assert_eq!(heard(&v1_sabm("KZ2X", "W1AW")).frame_type(), "SABM p");
    let rr = v1_s(false, v1::ax25::supervisory::Kind::Rr, 3, true);
    assert_eq!(heard(&rr).frame_type(), "RR r3 f");
}

#[test]
fn only_i_and_ui_frames_carry_information() {
    assert!(heard(&v1_ui("W1AW", "APRS", &[], b"hi")).carries_information());
    let i = v1_i(v1::ax25::Modulus::Modulus8, "KZ2X", "W1AW", 2, 5, b"");
    assert!(heard(&i).carries_information());
    assert!(!heard(&v1_sabm("KZ2X", "W1AW")).carries_information());
    assert!(!heard(&v1_s(true, v1::ax25::supervisory::Kind::Rr, 3, false)).carries_information());
}

#[test]
fn a_hop_displays_with_a_star_once_it_has_repeated() {
    assert_eq!(Hop { id: id("RELAY"), repeated: true }.to_string(), "RELAY*");
    assert_eq!(Hop { id: id("WIDE2-1"), repeated: false }.to_string(), "WIDE2-1");
}

fn at(seconds: i64) -> prost_types::Timestamp {
    prost_types::Timestamp { seconds, nanos: 0 }
}

fn v1_observed(frame: Option<v1::observed::Frame>) -> v1::Observed {
    v1::Observed {
        port: "vhf0".to_owned(),
        at: Some(at(45296)),
        direction: v1::Direction::Received.into(),
        raw: Vec::new(),
        frame,
        layer3: None,
    }
}

fn v1_seen(frame: v1::ax25::Frame, layer3: Option<v1::observed::Layer3>) -> v1::Observed {
    v1::Observed { layer3, ..v1_observed(Some(v1::observed::Frame::Ax25(frame))) }
}

fn observed(seen: &v1::Observed) -> Observed {
    Observed::try_from(seen).unwrap()
}

fn vhf0() -> port::Name {
    port::Name::parse("vhf0").unwrap()
}

#[test]
fn an_observation_is_the_port_the_moment_the_direction_and_what_packetd_decoded() {
    let ui = v1_ui("W1AW", "APRS", &[("RELAY", true)], b"hi");
    assert_eq!(
        observed(&v1_seen(ui.clone(), None)),
        Observed {
            port: vhf0(),
            at: jiff::Timestamp::from_second(45296).unwrap(),
            direction: Direction::Rx,
            decoded: Some(Decoded { frame: heard(&ui), layer3: None }),
        }
    );
}

#[test]
fn a_frame_sent_is_observed_as_transmitted() {
    let sent = v1::Observed {
        direction: v1::Direction::Transmitted.into(),
        ..v1_seen(v1_ui("W1AW", "APRS", &[], b"hi"), None)
    };
    assert_eq!(observed(&sent).direction, Direction::Tx);
}

#[test]
fn an_undecodable_or_arngll_observation_carries_no_frame() {
    let undecodable = v1_observed(Some(v1::observed::Frame::Undecodable(v1::Undecodable {})));
    assert_eq!(observed(&undecodable).decoded, None);
    let arngll = v1_observed(Some(v1::observed::Frame::Arngll(v1::arngll::Frame::default())));
    assert_eq!(observed(&arngll).decoded, None);
    assert_eq!(observed(&v1_observed(None)).decoded, None);
}

#[test]
fn an_observation_without_a_port_a_moment_or_a_readable_frame_is_malformed() {
    let no_port = v1::Observed { port: String::new(), ..v1_observed(None) };
    assert_eq!(refused(Observed::try_from(&no_port)), "port: a port name is empty");
    let no_moment = v1::Observed { at: None, ..v1_observed(None) };
    assert_eq!(refused(Observed::try_from(&no_moment)), "at: is absent");
    let bad_moment = v1::Observed {
        at: Some(prost_types::Timestamp { seconds: 0, nanos: 1_000_000_000 }),
        ..v1_observed(None)
    };
    assert_eq!(
        refused(Observed::try_from(&bad_moment)),
        "at: parameter 'subsecond nanosecond' is not in the required range of -999999999..=999999999"
    );
    let no_modulus = v1_seen(v1_i(v1::ax25::Modulus::Unspecified, "KZ2X", "W1AW", 0, 0, b""), None);
    assert_eq!(refused(Observed::try_from(&no_modulus)), "modulus: is absent");
}

fn v1_nodes(sender: &str, entries: Vec<v1::netrom::NodesEntry>) -> v1::observed::Layer3 {
    v1::observed::Layer3::Netrom(v1::netrom::Packet {
        origin: Some(id("N7LEM").into()),
        destination: Some(id("NODES").into()),
        ttl: 0,
        body: Some(v1::netrom::packet::Body::Nodes(v1::netrom::Nodes {
            sender: Some(alias(sender)),
            entries,
        })),
    })
}

fn v1_transport(transport: v1::netrom::Transport) -> v1::observed::Layer3 {
    v1::observed::Layer3::Netrom(v1::netrom::Packet {
        origin: Some(id("G8BPQ").into()),
        destination: Some(id("W1AW").into()),
        ttl: 7,
        body: Some(v1::netrom::packet::Body::Transport(transport)),
    })
}

fn connect_request() -> v1::netrom::Transport {
    v1::netrom::Transport {
        circuit_index: 1,
        circuit_id: 2,
        tx_sequence: 0,
        rx_sequence: 0,
        opcode: v1::netrom::transport::Opcode::ConnectRequest.into(),
        choke: false,
        nak: false,
        more: false,
        info: vec![4],
        detail: Some(v1::netrom::transport::Detail::ConnectRequest(v1::netrom::ConnectRequest {
            window: 4,
            user: Some(id("KF7HVM").into()),
            node: Some(id("N7LEM").into()),
        })),
    }
}

fn layer3(seen: v1::observed::Layer3) -> Layer3 {
    let ui = v1_ui("N7LEM", "NODES", &[], b"");
    observed(&v1_seen(ui, Some(seen))).decoded.unwrap().layer3.unwrap()
}

#[test]
fn a_nodes_broadcast_is_typed_with_its_sender_and_its_entries() {
    let entry = v1::netrom::NodesEntry {
        node: Some(id("VK2DOT").into()),
        alias: Some(alias("VK2NOD")),
        neighbour: Some(id("G8BPQ").into()),
        quality: 180,
    };
    let withdrawn = v1::netrom::NodesEntry { quality: 0, ..entry.clone() };
    assert_eq!(
        layer3(v1_nodes("#SEA", vec![entry, withdrawn])),
        Layer3::Netrom(layer3::netrom::Packet {
            origin: id("N7LEM"),
            destination: id("NODES"),
            ttl: 0,
            body: layer3::netrom::Body::Nodes(layer3::netrom::Nodes {
                sender: netrom::Alias::new("#SEA").unwrap(),
                entries: vec![
                    layer3::netrom::Entry {
                        node: id("VK2DOT"),
                        alias: netrom::Alias::new("VK2NOD").unwrap(),
                        neighbor: id("G8BPQ"),
                        quality: netrom::routing::Quality::new(180),
                    },
                    layer3::netrom::Entry {
                        node: id("VK2DOT"),
                        alias: netrom::Alias::new("VK2NOD").unwrap(),
                        neighbor: id("G8BPQ"),
                        quality: None,
                    },
                ],
            }),
        })
    );
}

#[test]
fn a_transport_frame_is_typed_with_its_circuit_its_numbers_its_flags_and_its_detail() {
    assert_eq!(
        layer3(v1_transport(connect_request())),
        Layer3::Netrom(layer3::netrom::Packet {
            origin: id("G8BPQ"),
            destination: id("W1AW"),
            ttl: 7,
            body: layer3::netrom::Body::Transport(layer3::netrom::Transport {
                index: 1,
                id: 2,
                tx: 0,
                rx: 0,
                opcode: Opcode::ConnectRequest,
                choke: false,
                nak: false,
                more: false,
                detail: Some(layer3::netrom::Detail::ConnectRequest {
                    window: 4,
                    user: id("KF7HVM"),
                    node: id("N7LEM"),
                }),
                info: Bytes::from_static(&[4]),
            }),
        })
    );
    let info = v1::netrom::Transport {
        tx_sequence: 3,
        rx_sequence: 5,
        opcode: v1::netrom::transport::Opcode::Info.into(),
        more: true,
        info: b"data".to_vec(),
        detail: None,
        ..connect_request()
    };
    let Layer3::Netrom(layer3::netrom::Packet {
        body: layer3::netrom::Body::Transport(typed), ..
    }) = layer3(v1_transport(info))
    else {
        panic!("a transport frame");
    };
    assert_eq!(
        (typed.tx, typed.rx, typed.opcode, typed.more, typed.detail, typed.info.as_ref()),
        (3, 5, Opcode::Information, true, None, b"data".as_slice())
    );
}

#[test]
fn every_opcode_crosses_and_a_transport_frame_under_none_is_malformed() {
    use v1::netrom::transport::Opcode as V;
    for (wire, typed) in [
        (V::ConnectRequest, Opcode::ConnectRequest),
        (V::ConnectAck, Opcode::ConnectAck),
        (V::DisconnectRequest, Opcode::DisconnectRequest),
        (V::DisconnectAck, Opcode::DisconnectAck),
        (V::Info, Opcode::Information),
        (V::InfoAck, Opcode::InformationAck),
        (V::Datagram, Opcode::Datagram),
        (V::Reset, Opcode::Reset),
    ] {
        let transport =
            v1::netrom::Transport { opcode: wire.into(), detail: None, ..connect_request() };
        let Layer3::Netrom(layer3::netrom::Packet {
            body: layer3::netrom::Body::Transport(crossed),
            ..
        }) = layer3(v1_transport(transport))
        else {
            panic!("a transport frame");
        };
        assert_eq!(crossed.opcode, typed);
    }
    let none = v1::netrom::Transport { opcode: V::Unspecified.into(), ..connect_request() };
    let seen = v1_seen(v1_ui("N7LEM", "NODES", &[], b""), Some(v1_transport(none)));
    assert_eq!(refused(Observed::try_from(&seen)), "opcode: is absent");
}

#[test]
fn a_layer_3_payload_packetd_did_not_decode_crosses_as_its_bytes() {
    let other = v1::observed::Layer3::Netrom(v1::netrom::Packet {
        origin: Some(id("G8BPQ").into()),
        destination: Some(id("W1AW").into()),
        ttl: 7,
        body: Some(v1::netrom::packet::Body::Other(vec![1, 2, 3])),
    });
    let Layer3::Netrom(packet) = layer3(other) else { panic!("NET/ROM") };
    assert_eq!(packet.body, layer3::netrom::Body::Other(Bytes::from_static(&[1, 2, 3])));
}

fn v1_arp() -> v1::Arp {
    v1::Arp {
        operation: 2,
        sender_hardware: Some(id("N7LEM-1").into()),
        sender: 0x2C58_0101,
        target_hardware: None,
        target: 0x2C58_0202,
    }
}

#[test]
fn an_arp_packet_is_typed_with_its_operation_its_callsigns_and_its_addresses() {
    assert_eq!(
        layer3(v1::observed::Layer3::Arp(v1_arp())),
        Layer3::Arp(crate::types::arp::Packet {
            operation: crate::types::arp::Operation::Reply,
            sender_hardware: id("N7LEM-1"),
            sender: std::net::Ipv4Addr::new(44, 88, 1, 1),
            target_hardware: None,
            target: std::net::Ipv4Addr::new(44, 88, 2, 2),
        })
    );
}

#[test]
fn an_arp_packet_without_its_sender_or_past_an_operation_is_malformed() {
    let ui = v1_ui("W1AW", "QST", &[], b"");
    let arp = |arp: v1::Arp| {
        Observed::try_from(&v1_seen(ui.clone(), Some(v1::observed::Layer3::Arp(arp))))
    };
    assert_eq!(
        refused(arp(v1::Arp { sender_hardware: None, ..v1_arp() })),
        "sender_hardware: is absent"
    );
    assert_eq!(
        refused(arp(v1::Arp { operation: 65_536, ..v1_arp() })),
        "operation: 65536 is not 0 to 65535"
    );
}

#[test]
fn an_ip_header_is_typed_with_its_addresses_its_protocol_and_its_ports() {
    let ip = v1::Ip {
        src: 0x2C58_0101,
        dst: 0x2C58_0202,
        protocol: 6,
        length: 40,
        ports: Some(v1::Ports { src: 23, dst: 1234 }),
    };
    assert_eq!(
        layer3(v1::observed::Layer3::Ip(ip)),
        Layer3::Ip(crate::types::ip::Header {
            src: std::net::Ipv4Addr::new(44, 88, 1, 1),
            dst: std::net::Ipv4Addr::new(44, 88, 2, 2),
            protocol: 6,
            length: 40,
            ports: Some(crate::types::ip::Ports { src: 23, dst: 1234 }),
        })
    );
    let ui = v1_ui("W1AW", "QST", &[], b"");
    let seen =
        |ip: v1::Ip| Observed::try_from(&v1_seen(ui.clone(), Some(v1::observed::Layer3::Ip(ip))));
    assert_eq!(refused(seen(v1::Ip { protocol: 256, ..ip })), "protocol: 256 is not 0 to 255");
    assert_eq!(refused(seen(v1::Ip { length: 65_536, ..ip })), "length: 65536 is not 0 to 65535");
    let ports = Some(v1::Ports { src: 65_536, dst: 1 });
    assert_eq!(refused(seen(v1::Ip { ports, ..ip })), "ports: 65536 is not 0 to 65535");
}

fn v1_rose(packet: v1::rose::Packet) -> v1::observed::Layer3 {
    v1::observed::Layer3::Rose(packet)
}

#[test]
fn a_rose_packet_is_typed_with_its_channel_its_kind_and_its_parties() {
    let call = v1::rose::Packet {
        lci: 5,
        r#type: v1::rose::packet::Type::CallRequest.into(),
        calling: Some(v1::rose::Station {
            address: Some(x121("3100", "123456")),
            callsign: Some(id("W1AW").into()),
        }),
        called: Some(v1::rose::Station { address: Some(x121("3100", "654321")), callsign: None }),
        cleared: None,
        data: b"hi".to_vec(),
    };
    assert_eq!(
        layer3(v1_rose(call)),
        Layer3::Rose(layer3::rose::Packet {
            lci: 5,
            kind: layer3::rose::Kind::CallRequest,
            calling: Some(layer3::rose::Station {
                address: rose::Address::parse("3100123456").unwrap(),
                callsign: Some(id("W1AW")),
            }),
            called: Some(layer3::rose::Station {
                address: rose::Address::parse("3100654321").unwrap(),
                callsign: None,
            }),
            cleared: None,
            data: Bytes::from_static(b"hi"),
        })
    );
    let clear = v1::rose::Packet {
        lci: 5,
        r#type: v1::rose::packet::Type::ClearRequest.into(),
        calling: None,
        called: None,
        cleared: Some(v1::rose::Cleared { cause: 1, diagnostic: 0x42, local: false }),
        data: Vec::new(),
    };
    let Layer3::Rose(typed) = layer3(v1_rose(clear)) else { panic!("ROSE") };
    assert_eq!(
        (typed.kind, typed.cleared),
        (
            layer3::rose::Kind::ClearRequest,
            Some(layer3::rose::Cleared { cause: 1, diagnostic: 0x42 })
        )
    );
}

#[test]
fn every_rose_packet_type_crosses_and_one_under_none_is_malformed() {
    use v1::rose::packet::Type as T;
    for (wire, typed) in [
        (T::CallRequest, layer3::rose::Kind::CallRequest),
        (T::CallAccepted, layer3::rose::Kind::CallAccepted),
        (T::ClearRequest, layer3::rose::Kind::ClearRequest),
        (T::ClearConfirmation, layer3::rose::Kind::ClearConfirmation),
        (T::Data, layer3::rose::Kind::Data),
        (T::Rr, layer3::rose::Kind::Rr),
        (T::Rnr, layer3::rose::Kind::Rnr),
        (T::ResetRequest, layer3::rose::Kind::ResetRequest),
        (T::ResetConfirmation, layer3::rose::Kind::ResetConfirmation),
        (T::RestartRequest, layer3::rose::Kind::RestartRequest),
        (T::RestartConfirmation, layer3::rose::Kind::RestartConfirmation),
        (T::Diagnostic, layer3::rose::Kind::Diagnostic),
    ] {
        let packet = v1::rose::Packet { lci: 1, r#type: wire.into(), ..Default::default() };
        let Layer3::Rose(crossed) = layer3(v1_rose(packet)) else { panic!("ROSE") };
        assert_eq!(crossed.kind, typed);
    }
    let none = v1::rose::Packet { lci: 1, r#type: T::Unspecified.into(), ..Default::default() };
    let seen = v1_seen(v1_ui("N7LEM", "NODES", &[], b""), Some(v1_rose(none)));
    assert_eq!(refused(Observed::try_from(&seen)), "type: is absent");
}

fn v1_heard(station: Option<v1::heard::Station>, via: &[(&str, bool)]) -> v1::Heard {
    v1::Heard {
        port: "vhf0".to_owned(),
        at: Some(at(45296)),
        station,
        via: via
            .iter()
            .map(|&(call, repeated)| v1::ax25::Digipeater {
                address: Some(id(call).into()),
                repeated,
            })
            .collect(),
    }
}

#[test]
fn a_station_heard_is_the_port_the_moment_the_station_and_its_path() {
    let heard = v1_heard(
        Some(v1::heard::Station::Ax25(id("W1AW").into())),
        &[("RELAY", true), ("WIDE2-1", false)],
    );
    assert_eq!(
        Heard::try_from(&heard),
        Ok(Heard {
            port: vhf0(),
            at: jiff::Timestamp::from_second(45296).unwrap(),
            station: id("W1AW"),
            via: vec![
                Hop { id: id("RELAY"), repeated: true },
                Hop { id: id("WIDE2-1"), repeated: false }
            ],
        })
    );
}

#[test]
fn a_station_heard_that_is_not_an_ax25_station_is_malformed() {
    let arngll = v1_heard(Some(v1::heard::Station::Arngll(ham64("N7LEM"))), &[]);
    assert_eq!(refused(Heard::try_from(&arngll)), "station: not an AX.25 station");
    assert_eq!(refused(Heard::try_from(&v1_heard(None, &[]))), "station: is absent");
}

#[test]
fn a_monitor_event_is_an_observation_a_station_heard_or_a_count_of_frames_lost() {
    let seen = v1_observed(None);
    let event = |event| v1::MonitorEvent { event: Some(event) };
    assert_eq!(
        MonitorEvent::try_from(&event(v1::monitor_event::Event::Observed(Box::new(seen.clone())))),
        Ok(MonitorEvent::Observed(observed(&seen)))
    );
    let heard = v1_heard(Some(v1::heard::Station::Ax25(id("W1AW").into())), &[]);
    assert_eq!(
        MonitorEvent::try_from(&event(v1::monitor_event::Event::Heard(heard.clone()))),
        Ok(MonitorEvent::Heard(Heard::try_from(&heard).unwrap()))
    );
    assert_eq!(
        MonitorEvent::try_from(&event(v1::monitor_event::Event::Dropped(v1::Dropped { count: 3 }))),
        Ok(MonitorEvent::Dropped(3))
    );
    assert_eq!(
        refused(MonitorEvent::try_from(&v1::MonitorEvent { event: None })),
        "event: is absent"
    );
}

fn local(reason: v1::local::Reason) -> v1::Closed {
    v1::Closed { cause: Some(v1::closed::Cause::Local(v1::Local { reason: reason.into() })) }
}

fn ax25_closed(reason: v1::ax25::closed::Reason) -> v1::Closed {
    v1::Closed { cause: Some(v1::closed::Cause::Ax25(v1::ax25::Closed { reason: reason.into() })) }
}

fn netrom_closed(reason: v1::netrom::closed::Reason) -> v1::Closed {
    v1::Closed {
        cause: Some(v1::closed::Cause::Netrom(v1::netrom::Closed { reason: reason.into() })),
    }
}

#[test]
fn a_close_from_packetd_is_a_reason_and_a_detail() {
    use v1::local::Reason as L;
    let close = |reason, detail: &str| Close { reason, detail: detail.to_owned() };
    for (closed, expected) in [
        (ax25_closed(v1::ax25::closed::Reason::Disconnected), Close::normal()),
        (ax25_closed(v1::ax25::closed::Reason::Shutdown), Close::normal()),
        (ax25_closed(v1::ax25::closed::Reason::ShutdownUnacknowledged), Close::normal()),
        (ax25_closed(v1::ax25::closed::Reason::TimedOut), close(Reason::Timeout, "")),
        (ax25_closed(v1::ax25::closed::Reason::Reset), close(Reason::LinkFailure, "reset")),
        (
            ax25_closed(v1::ax25::closed::Reason::FrameReject),
            close(Reason::LinkFailure, "frame rejected"),
        ),
        (
            ax25_closed(v1::ax25::closed::Reason::Unspecified),
            close(Reason::DaemonFailure, "closed"),
        ),
        (netrom_closed(v1::netrom::closed::Reason::Disconnected), Close::normal()),
        (netrom_closed(v1::netrom::closed::Reason::TimedOut), close(Reason::Timeout, "")),
        (netrom_closed(v1::netrom::closed::Reason::Reset), close(Reason::LinkFailure, "reset")),
        (netrom_closed(v1::netrom::closed::Reason::Shutdown), Close::normal()),
        (
            v1::Closed {
                cause: Some(v1::closed::Cause::Rose(v1::rose::Cleared {
                    cause: 1,
                    diagnostic: 2,
                    local: false,
                })),
            },
            close(Reason::Cleared { cause: 1, diagnostic: 2, local: false }, ""),
        ),
        (local(L::Aborted), Close::normal()),
        (local(L::Idle), Close::normal()),
        (local(L::PortDown), close(Reason::LinkFailure, "port down")),
        (local(L::Stopping), close(Reason::DaemonShutdown, "packetd stopping")),
        (local(L::NoRoute), close(Reason::DaemonFailure, "no route")),
        (local(L::Restarted), close(Reason::DaemonFailure, "packetd restarted")),
        (local(L::Unspecified), close(Reason::DaemonFailure, "not known")),
        (v1::Closed { cause: None }, close(Reason::DaemonFailure, "closed")),
    ] {
        assert_eq!(Close::from(&closed), expected, "{closed:?}");
    }
}

#[test]
fn an_endpoint_crosses_as_a_stream_connect_request_for_its_protocol() {
    use v1::connect_request::Protocol;
    let stream = v1::SocketType::Stream.into();
    let ax25 = Endpoint::Ax25 {
        port: Some(vhf0()),
        dst: id("W1AW"),
        via: vec![id("RELAY")],
        src: id("N7LEM-2"),
    };
    assert_eq!(
        v1::ConnectRequest::from(&ax25),
        v1::ConnectRequest {
            r#type: stream,
            protocol: Some(Protocol::Ax25(v1::ax25::Connect {
                destination: Some(id("W1AW").into()),
                source: Some(id("N7LEM-2").into()),
                via: vec![id("RELAY").into()],
                port: Some("vhf0".to_owned()),
                options: None,
            })),
        }
    );
    let served_here =
        Endpoint::Ax25 { port: None, dst: id("W1AW"), via: vec![id("RELAY")], src: id("N7LEM-2") };
    let Some(Protocol::Ax25(connect)) = v1::ConnectRequest::from(&served_here).protocol else {
        panic!("AX.25");
    };
    assert_eq!(connect.port, None);
    let netrom = Endpoint::Netrom { dst: id("VK2DOT"), user: id("N7LEM") };
    assert_eq!(
        v1::ConnectRequest::from(&netrom),
        v1::ConnectRequest {
            r#type: stream,
            protocol: Some(Protocol::Netrom(v1::netrom::Connect {
                destination: Some(id("VK2DOT").into()),
                user: Some(id("N7LEM").into()),
                options: None,
            })),
        }
    );
    let rose = Endpoint::Rose {
        dst: rose::Address::parse("3100555123").unwrap(),
        user: id("N7LEM"),
        called: Some(id("VK2DOT-9")),
    };
    assert_eq!(
        v1::ConnectRequest::from(&rose),
        v1::ConnectRequest {
            r#type: stream,
            protocol: Some(Protocol::Rose(v1::rose::Connect {
                destination: Some(x121("3100", "555123")),
                called: Some(id("VK2DOT-9").into()),
                user: Some(id("N7LEM").into()),
                via: Vec::new(),
                options: None,
            })),
        }
    );
}

mod properties {
    use super::*;
    use crate::types::ax25::testing::any_frame;

    fn owned(pid: u32) -> bool {
        matches!(pid, 0x01 | 0x08 | 0xCF)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_station_crosses_and_comes_back(callsign in "[A-Z0-9]{1,6}", ssid in 0u32..16) {
            let id = station::Id::try_from(&ax25(&callsign, ssid)).unwrap();
            prop_assert_eq!(station::Id::try_from(&v1::ax25::Address::from(id)), Ok(id));
            prop_assert_eq!(v1::ax25::Address::from(id), ax25(&callsign, ssid));
        }

        #[test]
        fn any_ax25_address_is_a_station_or_is_refused(callsign in any::<String>(), ssid in any::<u32>()) {
            if let Ok(id) = station::Id::try_from(&ax25(&callsign, ssid)) {
                prop_assert_eq!(v1::ax25::Address::from(id), ax25(&callsign.to_ascii_uppercase(), ssid));
            }
        }

        #[test]
        fn an_alias_crosses_and_comes_back(text in "[ -z]{0,5}[!-z]") {
            let parsed = netrom::Alias::try_from(&alias(&text)).unwrap();
            prop_assert_eq!(v1::netrom::Alias::from(parsed), alias(&text.to_ascii_uppercase()));
            prop_assert_eq!(netrom::Alias::try_from(&v1::netrom::Alias::from(parsed)), Ok(parsed));
        }

        #[test]
        fn any_text_is_an_alias_or_is_refused(text in any::<String>()) {
            if let Ok(parsed) = netrom::Alias::try_from(&alias(&text)) {
                prop_assert_eq!(netrom::Alias::try_from(&v1::netrom::Alias::from(parsed)), Ok(parsed));
            }
        }

        #[test]
        fn an_x121_address_crosses_and_comes_back(dnic in "[0-9]{4}", number in "[0-9]{6}") {
            let address = rose::Address::try_from(&x121(&dnic, &number)).unwrap();
            prop_assert_eq!(v1::rose::Address::from(address), x121(&dnic, &number));
        }

        #[test]
        fn any_dnic_and_number_are_an_address_or_are_refused(dnic in any::<String>(), number in any::<String>()) {
            if let Ok(address) = rose::Address::try_from(&x121(&dnic, &number)) {
                prop_assert_eq!(v1::rose::Address::from(address), x121(&dnic, &number));
            }
        }

        #[test]
        fn a_ham64_address_crosses_and_comes_back(text in "[A-Za-z0-9/-]{1,12}") {
            let address = arngll::Address::try_from(&ham64(&text)).unwrap();
            prop_assert_eq!(v1::arngll::Address::from(address), ham64(&text.to_ascii_uppercase()));
        }

        #[test]
        fn any_text_is_a_ham64_address_or_is_refused(text in any::<String>()) {
            if let Ok(address) = arngll::Address::try_from(&ham64(&text)) {
                prop_assert_eq!(arngll::Address::try_from(&v1::arngll::Address::from(address)), Ok(address));
            }
        }

        #[test]
        fn a_pid_is_a_clients_exactly_when_it_is_a_byte_the_implementation_does_not_own(pid in 0u32..512) {
            let client = ClientPid::try_from(pid);
            prop_assert_eq!(client.is_ok(), pid < 256 && !owned(pid));
            if let Ok(client) = client {
                prop_assert_eq!(u32::from(client), pid);
            }
        }

        #[test]
        fn any_ax25_frame_is_a_frame_or_is_refused(seen in any_v1_frame()) {
            if let Ok(frame) = Frame::try_from(&seen) {
                prop_assert_eq!(Frame::try_from(&v1::ax25::Frame::from(&frame)), Ok(frame));
            }
        }

        #[test]
        fn a_frame_crosses_and_comes_back(frame in any_frame()) {
            let crossed = v1::ax25::Frame::from(&frame);
            prop_assert_eq!(Frame::try_from(&crossed), Ok(frame));
        }

        #[test]
        fn any_observation_is_typed_or_is_refused(seen in any_v1_observed()) {
            let _ = Observed::try_from(&seen);
        }

        #[test]
        fn any_station_heard_is_typed_or_is_refused(heard in any_v1_heard()) {
            let _ = Heard::try_from(&heard);
        }
    }

    fn any_v1_timestamp() -> impl Strategy<Value = prost_types::Timestamp> {
        (any::<i64>(), any::<i32>())
            .prop_map(|(seconds, nanos)| prost_types::Timestamp { seconds, nanos })
    }

    fn any_v1_alias() -> impl Strategy<Value = v1::netrom::Alias> {
        any::<String>().prop_map(|alias| v1::netrom::Alias { alias })
    }

    fn any_v1_transport() -> impl Strategy<Value = v1::netrom::Transport> {
        let detail = prop_oneof![
            (any::<u32>(), prop::option::of(any_v1_address()), prop::option::of(any_v1_address()))
                .prop_map(|(window, user, node)| v1::netrom::transport::Detail::ConnectRequest(
                    v1::netrom::ConnectRequest { window, user, node }
                )),
            any::<u32>().prop_map(|window| v1::netrom::transport::Detail::ConnectAck(
                v1::netrom::ConnectAck { window }
            )),
        ];
        (
            (any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>(), 0i32..10),
            (any::<bool>(), any::<bool>(), any::<bool>()),
            prop::collection::vec(any::<u8>(), 0..32),
            prop::option::of(detail),
        )
            .prop_map(
                |(
                    (circuit_index, circuit_id, tx_sequence, rx_sequence, opcode),
                    (choke, nak, more),
                    info,
                    detail,
                )| {
                    v1::netrom::Transport {
                        circuit_index,
                        circuit_id,
                        tx_sequence,
                        rx_sequence,
                        opcode,
                        choke,
                        nak,
                        more,
                        info,
                        detail,
                    }
                },
            )
    }

    fn any_v1_netrom() -> impl Strategy<Value = v1::netrom::Packet> {
        let entry = (
            prop::option::of(any_v1_address()),
            prop::option::of(any_v1_alias()),
            prop::option::of(any_v1_address()),
            any::<u32>(),
        )
            .prop_map(|(node, alias, neighbour, quality)| v1::netrom::NodesEntry {
                node,
                alias,
                neighbour,
                quality,
            });
        let body = prop_oneof![
            any_v1_transport().prop_map(v1::netrom::packet::Body::Transport),
            (prop::option::of(any_v1_alias()), prop::collection::vec(entry, 0..4)).prop_map(
                |(sender, entries)| v1::netrom::packet::Body::Nodes(v1::netrom::Nodes {
                    sender,
                    entries
                })
            ),
            prop::collection::vec(any::<u8>(), 0..32).prop_map(v1::netrom::packet::Body::Other),
        ];
        (
            prop::option::of(any_v1_address()),
            prop::option::of(any_v1_address()),
            any::<u32>(),
            prop::option::of(body),
        )
            .prop_map(|(origin, destination, ttl, body)| v1::netrom::Packet {
                origin,
                destination,
                ttl,
                body,
            })
    }

    fn any_v1_rose_station() -> impl Strategy<Value = v1::rose::Station> {
        (
            prop::option::of((any::<String>(), any::<String>()).prop_map(|(d, n)| x121(&d, &n))),
            prop::option::of(any_v1_address()),
        )
            .prop_map(|(address, callsign)| v1::rose::Station { address, callsign })
    }

    fn any_v1_rose() -> impl Strategy<Value = v1::rose::Packet> {
        let cleared = (any::<u32>(), any::<u32>(), any::<bool>())
            .prop_map(|(cause, diagnostic, local)| v1::rose::Cleared { cause, diagnostic, local });
        (
            any::<u32>(),
            0i32..14,
            prop::option::of(any_v1_rose_station()),
            prop::option::of(any_v1_rose_station()),
            prop::option::of(cleared),
            prop::collection::vec(any::<u8>(), 0..32),
        )
            .prop_map(|(lci, r#type, calling, called, cleared, data)| v1::rose::Packet {
                lci,
                r#type,
                calling,
                called,
                cleared,
                data,
            })
    }

    fn any_v1_ip() -> impl Strategy<Value = v1::Ip> {
        let ports = (0u32..70_000, 0u32..70_000).prop_map(|(src, dst)| v1::Ports { src, dst });
        (any::<u32>(), any::<u32>(), 0u32..300, 0u32..70_000, prop::option::of(ports)).prop_map(
            |(src, dst, protocol, length, ports)| v1::Ip { src, dst, protocol, length, ports },
        )
    }

    fn any_v1_arp() -> impl Strategy<Value = v1::Arp> {
        (
            0u32..70_000,
            prop::option::of(any_v1_address()),
            any::<u32>(),
            prop::option::of(any_v1_address()),
            any::<u32>(),
        )
            .prop_map(|(operation, sender_hardware, sender, target_hardware, target)| {
                v1::Arp { operation, sender_hardware, sender, target_hardware, target }
            })
    }

    fn any_v1_observed() -> impl Strategy<Value = v1::Observed> {
        let frame = prop_oneof![
            any_v1_frame().prop_map(v1::observed::Frame::Ax25),
            Just(v1::observed::Frame::Arngll(v1::arngll::Frame::default())),
            Just(v1::observed::Frame::Undecodable(v1::Undecodable {})),
        ];
        let layer3 = prop_oneof![
            any_v1_netrom().prop_map(v1::observed::Layer3::Netrom),
            any_v1_rose().prop_map(v1::observed::Layer3::Rose),
            any_v1_ip().prop_map(v1::observed::Layer3::Ip),
            any_v1_arp().prop_map(v1::observed::Layer3::Arp),
        ];
        (
            any::<String>(),
            prop::option::of(any_v1_timestamp()),
            0i32..4,
            prop::collection::vec(any::<u8>(), 0..32),
            prop::option::of(frame),
            prop::option::of(layer3),
        )
            .prop_map(|(port, at, direction, raw, frame, layer3)| v1::Observed {
                port,
                at,
                direction,
                raw,
                frame,
                layer3,
            })
    }

    fn any_v1_heard() -> impl Strategy<Value = v1::Heard> {
        let station = prop_oneof![
            any_v1_address().prop_map(v1::heard::Station::Ax25),
            any::<String>().prop_map(|text| v1::heard::Station::Arngll(ham64(&text))),
        ];
        (
            any::<String>(),
            prop::option::of(any_v1_timestamp()),
            prop::option::of(station),
            prop::collection::vec((prop::option::of(any_v1_address()), any::<bool>()), 0..3),
        )
            .prop_map(|(port, at, station, via)| v1::Heard {
                port,
                at,
                station,
                via: via
                    .into_iter()
                    .map(|(address, repeated)| v1::ax25::Digipeater { address, repeated })
                    .collect(),
            })
    }

    fn any_v1_address() -> impl Strategy<Value = v1::ax25::Address> {
        ("[A-Z0-9a-z ]{0,7}", 0u32..20).prop_map(|(callsign, ssid)| ax25(&callsign, ssid))
    }

    fn any_v1_control() -> impl Strategy<Value = v1::ax25::Control> {
        use v1::ax25::control::Kind;
        let kind = prop_oneof![
            (0u32..300, 0u32..300, any::<bool>())
                .prop_map(|(ns, nr, poll)| Kind::I(v1::ax25::Information { ns, nr, poll })),
            (0i32..6, 0u32..300, any::<bool>()).prop_map(|(kind, nr, poll_final)| Kind::S(
                v1::ax25::Supervisory { kind, nr, poll_final }
            )),
            (0i32..11, any::<bool>())
                .prop_map(|(kind, poll_final)| Kind::U(v1::ax25::Unnumbered { kind, poll_final })),
        ];
        prop::option::of(kind).prop_map(|kind| v1::ax25::Control { kind })
    }

    fn any_v1_frame() -> impl Strategy<Value = v1::ax25::Frame> {
        (
            prop::option::of(any_v1_address()),
            prop::option::of(any_v1_address()),
            prop::collection::vec((prop::option::of(any_v1_address()), any::<bool>()), 0..3),
            any::<bool>(),
            prop::option::of(any_v1_control()),
            0i32..4,
            prop::option::of(0u32..300),
            prop::collection::vec(any::<u8>(), 0..8),
        )
            .prop_map(
                |(destination, source, via, command, control, modulus, pid, info)| {
                    v1::ax25::Frame {
                        destination,
                        source,
                        via: via
                            .into_iter()
                            .map(|(address, repeated)| v1::ax25::Digipeater { address, repeated })
                            .collect(),
                        command,
                        control,
                        modulus,
                        pid,
                        info,
                    }
                },
            )
    }
}
