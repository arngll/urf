// SPDX-License-Identifier: ISC

mod properties;
mod strategy;

use std::collections::BTreeSet;
use std::num::NonZeroU16;
use std::time::Duration;

use bytes::Bytes;
use packet_api::v1::{self, ErrorReason};
use strum::IntoEnumIterator;
use tonic::{Code, Status};
use tonic_types::StatusExt;
use urf_protocol::ax25::{ControlField, Modulus, Pid, Poll, Seq};

use super::{
    Bounded, Kind, Local, Malformed, OptionRefused, Settings, State, count, optional_moment,
    read_callsign, read_count,
};
use crate::ax25::wire::{ClientPid, Path, Version};
use crate::ax25::{N2, T1};
use crate::monitor::Frame;
use crate::monitor::wire::{Seen, Watch};
use crate::netrom::Alias;
use crate::packet::calls::{
    AttachEvent, AttachRequest, Ax25, Bind, Cause, Circuit, ConnectRequest, Control, Endpoint,
    Figures, ListenEvent, Netrom, Outcome, Reject, Rose, SequenceNumbers, Unfit,
};
use crate::packet::link::{Framing, Loss, Medium, Mode, Modulation, Occupancy, Port};
use crate::packet::status;
use crate::rose::codec::packet::Lci;
use crate::rose::{Address as X121, MaxCalls};
use crate::station;
use crate::station::testing::id;
use crate::station::wire::{Client, Configure, Neighbor, NeighborOptions, NeighborStatus};
use crate::{arngll, ax25, netrom, port, rose};

fn wire_id(callsign: &str, ssid: u32) -> v1::ax25::Address {
    v1::ax25::Address { callsign: callsign.to_owned(), ssid }
}

fn secs(seconds: i64) -> prost_types::Duration {
    prost_types::Duration { seconds, nanos: 0 }
}

fn option(value: v1::ax25::option::Value) -> v1::ax25::Option {
    v1::ax25::Option { value: Some(value) }
}

fn wire_dial() -> v1::ax25::Dial {
    v1::ax25::Dial {
        destination: Some(wire_id("W1AW", 0)),
        ssid: Some(7),
        via: vec![wire_id("K1ABC", 1)],
        port: Some("vhf".to_owned()),
        mode: Some(v1::LinkMode {
            modulation: v1::Modulation::G3ruh9600.into(),
            framing: v1::Framing::Il2pc.into(),
        }),
        options: vec![
            option(v1::ax25::option::Value::Window(4)),
            option(v1::ax25::option::Value::T3(secs(0))),
        ],
        source: None,
        behind: vec![],
    }
}

fn wire_connect(dial: v1::ax25::Dial) -> v1::ax25::ConnectRequest {
    let endpoint = v1::ax25::Endpoint { descriptor: Bytes::from_static(b"endpoint") };
    v1::ax25::ConnectRequest { endpoint: Some(endpoint), dial: Some(dial) }
}

fn refused<T, M>(message: M) -> (String, String)
where
    T: std::fmt::Debug + TryFrom<M, Error = Malformed>,
{
    let malformed = T::try_from(message).unwrap_err();
    (malformed.field().to_owned(), malformed.why().to_owned())
}

fn named(field: &str, why: &str) -> (String, String) {
    (field.to_owned(), why.to_owned())
}

#[test]
fn a_rose_node_answers_for_an_address() {
    let node = v1::rose::Node {
        ax25: Some(crate::station::testing::id("NJ7P").into()),
        addresses: vec![],
        far_ends: vec![],
    };
    assert_eq!(refused::<rose::wire::Node, _>(node), named("addresses", "is absent"));
}

fn wire_node(far_ends: Vec<v1::rose::FarEnd>) -> v1::rose::Node {
    v1::rose::Node { ax25: Some(wire_id("NJ7P", 0)), addresses: vec![x121()], far_ends }
}

fn wire_far_end(digits: u32, options: Vec<i32>) -> v1::rose::FarEnd {
    v1::rose::FarEnd { prefix: Some(x121()), digits, options }
}

#[test]
fn a_rose_node_has_the_options_of_each_far_end_prefix_and_each_option_once() {
    let given = wire_node(vec![wire_far_end(4, vec![3, 2]), wire_far_end(0, vec![4])]);
    let node = rose::wire::Node::try_from(given).unwrap();
    let address = "2403110100".parse::<crate::rose::Address>().unwrap();
    let expected = rose::wire::FarEnds::from([
        (address.prefix(0), BTreeSet::from([rose::wire::Workaround::ResendAfterReset])),
        (
            address.prefix(4),
            BTreeSet::from([
                rose::wire::Workaround::MessagePerPacket,
                rose::wire::Workaround::NoInterrupts,
            ]),
        ),
    ]);
    assert_eq!(node.far_ends, expected);
    let listed = |dnic: &str, digits, options| v1::rose::FarEnd {
        prefix: Some(v1::rose::Address { dnic: dnic.to_owned(), number: "000000".to_owned() }),
        digits,
        options,
    };
    assert_eq!(
        v1::rose::Node::from(node).far_ends,
        [listed("0000", 0, vec![4]), listed("2403", 4, vec![2, 3])]
    );
}

#[test]
fn a_far_end_prefix_given_again_replaces_its_options() {
    let given = wire_node(vec![wire_far_end(4, vec![1]), wire_far_end(4, vec![2])]);
    let address = "2403110100".parse::<crate::rose::Address>().unwrap();
    assert_eq!(
        rose::wire::Node::try_from(given).unwrap().far_ends,
        rose::wire::FarEnds::from([(
            address.prefix(4),
            BTreeSet::from([rose::wire::Workaround::MessagePerPacket])
        )])
    );
}

#[test]
fn a_far_end_that_is_not_one_is_refused_naming_it() {
    let refusal = |far_end| refused::<rose::wire::Node, _>(wire_node(vec![far_end]));
    assert_eq!(
        refusal(wire_far_end(4, vec![2, 2])),
        named("far_ends[0].options[1]", "message_per_packet is listed twice")
    );
    assert_eq!(
        refusal(wire_far_end(4, vec![6])),
        named("far_ends[0].options[0]", "6 names no option")
    );
    assert_eq!(
        refusal(wire_far_end(11, vec![1])),
        named("far_ends[0].digits", "11 is not 0 to 10")
    );
    assert_eq!(
        refusal(v1::rose::FarEnd { prefix: None, digits: 4, options: vec![1] }),
        named("far_ends[0].prefix", "is absent")
    );
}

#[test]
fn a_connect_request_is_the_call_it_describes_both_ways() {
    let request = ConnectRequest::<Ax25> {
        endpoint: Endpoint::new(Bytes::from_static(b"endpoint")),
        dial: ax25::wire::Dial {
            destination: id("W1AW"),
            ssid: Some(id("KZ2X-7").ssid()),
            via: Path::new(vec![id("K1ABC-1")]).unwrap(),
            port: Some("vhf".parse::<port::Name>().unwrap()),
            mode: Some(Mode { modulation: Modulation::G3ruh9600, framing: Framing::Il2pc }),
            options: Settings::new(vec![
                ax25::wire::Setting::Window(Bounded::new(4).unwrap()),
                ax25::wire::Setting::T3(None),
            ])
            .unwrap(),
            behalf: None,
        },
    };
    let message = wire_connect(wire_dial());
    assert_eq!(v1::ax25::ConnectRequest::from(request.clone()), message);
    assert_eq!(ConnectRequest::try_from(message), Ok(request));
}

#[test]
fn a_connect_request_names_its_endpoint() {
    let nowhere = v1::ax25::ConnectRequest { endpoint: None, ..wire_connect(wire_dial()) };
    assert_eq!(refused::<ConnectRequest<Ax25>, _>(nowhere), named("endpoint", "is absent"));
}

#[test]
fn every_malformed_field_of_a_dial_is_named() {
    use v1::ax25::option::Value as V;
    let with = |change: &dyn Fn(&mut v1::ax25::Dial)| {
        let mut dial = wire_dial();
        change(&mut dial);
        refused::<ConnectRequest<Ax25>, _>(wire_connect(dial))
    };
    assert_eq!(with(&|d| d.destination = None), named("dial.destination", "is absent"));
    assert_eq!(
        with(&|d| d.destination = Some(wire_id("W1AW", 16))),
        named("dial.destination.ssid", "16 is not 0 to 15")
    );
    assert_eq!(with(&|d| d.ssid = Some(16)), named("dial.ssid", "16 is not 0 to 15"));
    assert_eq!(
        with(&|d| d.via.push(wire_id("K1ABC", 99))),
        named("dial.via[1].ssid", "99 is not 0 to 15")
    );
    assert_eq!(
        with(&|d| d.via = vec![wire_id("K1ABC", 1); 9]),
        named("dial.via", "9 is more than 8")
    );
    assert_eq!(with(&|d| d.port = Some(String::new())), named("dial.port", "a port name is empty"));
    assert_eq!(
        with(&|d| d.mode = Some(v1::LinkMode::default())),
        named("dial.mode.modulation", "is absent")
    );
    let options =
        |values: Vec<V>| with(&move |d| d.options = values.iter().cloned().map(option).collect());
    assert_eq!(options(vec![V::Window(0)]), named("dial.options[0].window", "0 is not 1 to 127"));
    assert_eq!(options(vec![V::N1(2049)]), named("dial.options[0].n1", "2049 is not 1 to 2048"));
    assert_eq!(
        options(vec![V::T1(secs(301))]),
        named("dial.options[0].t1", "301s is not 1s to 300s")
    );
    assert_eq!(
        options(vec![V::Pid(0xCF)]),
        named("dial.options[0].pid", "0xCF is the provider's (NET/ROM)")
    );
    assert_eq!(
        options(vec![V::Window(2), V::Window(3)]),
        named("dial.options", "Window is given twice")
    );
    assert_eq!(
        options(vec![V::Version(v1::ax25::Version::Version20.into()), V::Window(8)]),
        named("dial.options", "a window above 7 with version 2.0")
    );
    assert_eq!(
        options(vec![V::T2(secs(11)), V::T1(secs(10))]),
        named("dial.options", "T2 is longer than T1")
    );
    for every_pid in [true, false] {
        assert_eq!(
            options(vec![V::EveryPid(every_pid), V::Pid(0xCC)]),
            named("dial.options", "one PID and every PID")
        );
    }
}

#[test]
fn a_packets_pid_is_one_octet() {
    use v1::ax25::attach_request::Message;
    let written = |pid| v1::ax25::AttachRequest {
        message: Some(Message::Data(v1::ax25::Data { data: Bytes::from_static(b"x"), pid })),
    };
    let data = Bytes::from_static(b"x");
    let plain = AttachRequest::<Ax25>::Data(data.clone());
    assert_eq!(AttachRequest::try_from(written(None)), Ok(plain));
    let under = AttachRequest::<Ax25>::Under(ax25::wire::Under { pid: 0xCC, data });
    assert_eq!(AttachRequest::try_from(written(Some(0xCC))), Ok(under));
    let refused = AttachRequest::<Ax25>::try_from(written(Some(256))).unwrap_err();
    assert_eq!(refused, Unfit::Malformed(Malformed::new("data.pid", "256 is not 0 to 255")));
}

#[test]
fn lower_case_is_folded_and_not_refused() {
    assert_eq!(station::Id::try_from(wire_id("kz2x", 7)), Ok(id("KZ2X-7")));
    let alias = v1::netrom::Alias { alias: "bbs   ".to_owned() };
    assert_eq!(Alias::try_from(alias), Ok(Alias::new("BBS").unwrap()));
}

#[test]
fn a_mode_a_client_does_not_know_is_unknown_in_an_event_and_refused_in_a_request() {
    let unknown = v1::LinkMode { modulation: 99, framing: v1::Framing::Hdlc.into() };
    let linked = v1::Link {
        port: "vhf".to_owned(),
        medium: Some(v1::link::Medium::Radio(unknown)),
        bit_rate: 1200,
        largest_frame: 330,
    };
    let link = crate::packet::link::Link::try_from(linked).unwrap();
    assert_eq!(link.medium, Medium::Radio(None));
    let dial = v1::ax25::Dial { mode: Some(unknown), ..wire_dial() };
    assert_eq!(refused::<ax25::wire::Dial, _>(dial), named("mode.modulation", "is absent"));
}

#[test]
fn a_ports_paclen_goes_beside_its_largest_frame_both_ways_and_is_1_to_65535() {
    let wire = |paclen| v1::Port {
        name: "vhf".to_owned(),
        medium: Some(v1::port::Medium::Wire(v1::Wire {})),
        bit_rate: 1200,
        largest_frame: 256,
        largest_arngll_packet: 256,
        arngll_protocol: None,
        paclen,
        loss: None,
        occupancy: None,
        effective_packet_size: None,
    };
    let port = Port::try_from(wire(160)).unwrap();
    assert_eq!((port.largest_frame, port.paclen.get()), (256, 160));
    assert_eq!(v1::Port::from(port), wire(160));
    for (paclen, why) in [(0, "0 is not 1 to 65535"), (65_536, "65536 is not 1 to 65535")] {
        assert_eq!(refused::<Port, _>(wire(paclen)), named("paclen", why));
    }
}

#[test]
fn a_ports_largest_arngll_packet_goes_both_ways_and_is_1_to_65535() {
    let wire = |largest_arngll_packet| v1::Port { largest_arngll_packet, ..wire_port() };
    let port = Port::try_from(wire(1500)).unwrap();
    assert_eq!((port.largest_frame, port.largest_arngll_packet.get()), (256, 1500));
    assert_eq!(v1::Port::from(port), wire(1500));
    for (octets, why) in [(0, "0 is not 1 to 65535"), (65_536, "65536 is not 1 to 65535")] {
        assert_eq!(refused::<Port, _>(wire(octets)), named("largest_arngll_packet", why));
    }
}

fn wire_port() -> v1::Port {
    v1::Port {
        name: "vhf".to_owned(),
        medium: Some(v1::port::Medium::Wire(v1::Wire {})),
        bit_rate: 1200,
        largest_frame: 256,
        largest_arngll_packet: 256,
        arngll_protocol: None,
        paclen: 236,
        loss: Some(0.00052),
        occupancy: Some(0.12),
        effective_packet_size: Some(160),
    }
}

#[test]
fn a_ports_loss_occupancy_and_effective_packet_size_go_both_ways() {
    let port = Port::try_from(wire_port()).unwrap();
    assert_eq!(port.loss, Loss::new(0.00052));
    assert_eq!(port.occupancy, Occupancy::new(0.12));
    assert_eq!(port.effective_packet_size, NonZeroU16::new(160));
    assert_eq!(v1::Port::from(port), wire_port());
}

#[test]
fn a_port_without_a_loss_an_occupancy_or_an_effective_packet_size_goes_both_ways_without_them() {
    let wire = v1::Port { loss: None, occupancy: None, effective_packet_size: None, ..wire_port() };
    let port = Port::try_from(wire.clone()).unwrap();
    assert_eq!((port.loss, port.occupancy, port.effective_packet_size), (None, None, None));
    assert_eq!(v1::Port::from(port), wire);
}

#[test]
fn a_loss_is_a_number_not_below_zero() {
    let refusal = |loss| refused::<Port, _>(v1::Port { loss: Some(loss), ..wire_port() });
    assert_eq!(refusal(-0.5), named("loss", "-0.5 is not a number from 0 up"));
    assert_eq!(refusal(f64::NAN), named("loss", "NaN is not a number from 0 up"));
    assert_eq!(refusal(f64::INFINITY), named("loss", "inf is not a number from 0 up"));
}

#[test]
fn an_occupancy_is_0_to_1() {
    let refusal =
        |occupancy| refused::<Port, _>(v1::Port { occupancy: Some(occupancy), ..wire_port() });
    assert_eq!(refusal(-0.5), named("occupancy", "-0.5 is not 0 to 1"));
    assert_eq!(refusal(1.5), named("occupancy", "1.5 is not 0 to 1"));
    assert_eq!(refusal(f64::NAN), named("occupancy", "NaN is not 0 to 1"));
    for whole in [0.0, 1.0] {
        let port = Port::try_from(v1::Port { occupancy: Some(whole), ..wire_port() }).unwrap();
        assert_eq!(port.occupancy.map(Occupancy::fraction), Some(whole));
    }
}

#[test]
fn an_effective_packet_size_is_1_to_65535() {
    let refusal =
        |size| refused::<Port, _>(v1::Port { effective_packet_size: Some(size), ..wire_port() });
    assert_eq!(refusal(0), named("effective_packet_size", "0 is not 1 to 65535"));
    assert_eq!(refusal(65_536), named("effective_packet_size", "65536 is not 1 to 65535"));
}

#[test]
fn a_reason_a_client_does_not_know_is_unknown() {
    assert_eq!(Local::from(1), Local::NoRoute);
    assert_eq!(Local::from(0), Local::Unknown);
    assert_eq!(Local::from(99), Local::Unknown);
    assert_eq!(i32::from(Local::Stopping), 11);
    assert_eq!(State::from(2), State::Disconnecting);
    assert_eq!(OptionRefused::from(2), OptionRefused::NotLive);
    assert_eq!(ax25::wire::NotConnected::from(1).to_string(), "busy");
    assert_eq!(netrom::wire::Ended::from(3).to_string(), "reset");
}

#[test]
fn an_endpoint_with_an_open_ssid_advertises_nothing() {
    let name = |ssid, advertise| v1::netrom::Bind {
        name: Some(v1::netrom::Name {
            station: Some(v1::ax25::Pattern { callsign: "KZ2X".to_owned(), ssid }),
            advertise,
            families: vec![],
        }),
        backlog: None,
        answer_time: None,
    };
    let bbs = v1::netrom::Advertisement {
        alias: Some(v1::netrom::Alias { alias: "BBS".to_owned() }),
        quality: 200,
    };
    assert_eq!(
        Bind::<Netrom>::try_from(name(None, vec![])).unwrap().name,
        netrom::wire::Name::AnySsid("KZ2X".parse::<station::Callsign>().unwrap())
    );
    assert!(Bind::<Netrom>::try_from(name(Some(1), vec![bbs.clone()])).is_ok());
    assert_eq!(
        refused::<Bind<Netrom>, _>(name(None, vec![bbs])),
        named("name.advertise", "the SSID is open")
    );
}

#[test]
fn a_netrom_name_without_a_station_is_for_calls_only_and_has_no_aliases_or_families() {
    let nameless = |advertise, families| v1::netrom::Name { station: None, advertise, families };
    let name = netrom::wire::Name::try_from(nameless(vec![], vec![])).unwrap();
    assert_eq!(name, netrom::wire::Name::CallsOnly);
    assert_eq!(v1::netrom::Name::from(name), nameless(vec![], vec![]));
    let bbs = v1::netrom::Advertisement {
        alias: Some(v1::netrom::Alias { alias: "BBS".to_owned() }),
        quality: 200,
    };
    assert_eq!(
        refused::<netrom::wire::Name, _>(nameless(vec![bbs], vec![])),
        named("advertise", "the name has no station")
    );
    assert_eq!(
        refused::<netrom::wire::Name, _>(nameless(vec![], vec![wire_family(0x0C, 0x0C)])),
        named("families", "the name has no station")
    );
}

#[test]
fn a_netrom_dial_names_the_user_it_is_for() {
    let wire = |user| v1::netrom::Dial {
        destination: Some(v1::netrom::dial::Destination::Node(wire_id("W2XYZ", 0))),
        user,
        through: None,
        options: vec![],
    };
    let dial = netrom::wire::Dial {
        destination: netrom::wire::Called::Node(id("W2XYZ")),
        user: id("W1ABC-3"),
        through: None,
        options: Settings::default(),
    };
    assert_eq!(netrom::wire::Dial::try_from(wire(Some(wire_id("W1ABC", 3)))).unwrap(), dial);
    assert_eq!(v1::netrom::Dial::from(dial), wire(Some(wire_id("W1ABC", 3))));
    assert_eq!(refused::<netrom::wire::Dial, _>(wire(None)), named("user", "is absent"));
}

fn wire_family(family: u32, id: u32) -> v1::netrom::Family {
    v1::netrom::Family { family, id }
}

fn datagram_name(
    ssid: Option<u32>,
    advertise: Vec<v1::netrom::Advertisement>,
    families: Vec<v1::netrom::Family>,
) -> v1::netrom::Name {
    v1::netrom::Name {
        station: Some(v1::ax25::Pattern { callsign: "KZ2X".to_owned(), ssid }),
        advertise,
        families,
    }
}

#[test]
fn a_name_that_lists_families_is_a_whole_address_and_advertises_nothing() {
    let ip = || vec![wire_family(0x0C, 0x0C)];
    let name = netrom::wire::Name::try_from(datagram_name(Some(0), vec![], ip())).unwrap();
    let netrom::wire::Name::Datagrams { node, families } = name else { panic!("a datagram name") };
    assert_eq!(node, id("KZ2X"));
    assert_eq!(families.iter().collect::<Vec<_>>(), [netrom::wire::ClientFamily::IP]);
    assert_eq!(
        refused::<netrom::wire::Name, _>(datagram_name(None, vec![], ip())),
        named("families", "the SSID is open")
    );
    let bbs = v1::netrom::Advertisement {
        alias: Some(v1::netrom::Alias { alias: "BBS".to_owned() }),
        quality: 200,
    };
    assert_eq!(
        refused::<netrom::wire::Name, _>(datagram_name(Some(0), vec![bbs], ip())),
        named("advertise", "the name lists families")
    );
}

#[test]
fn the_providers_families_are_not_a_clients() {
    for (id, which) in [(0x00, "L3RTT"), (0x01, "NRR")] {
        let name = datagram_name(Some(0), vec![], vec![wire_family(0x00, id)]);
        assert_eq!(
            refused::<netrom::wire::Name, _>(name),
            named("families[0]", &format!("{which} is the provider's"))
        );
    }
    let twice = datagram_name(Some(0), vec![], vec![wire_family(12, 12), wire_family(12, 12)]);
    assert_eq!(refused::<netrom::wire::Name, _>(twice), named("families[1]", "IP is listed twice"));
    let wide = datagram_name(Some(0), vec![], vec![wire_family(256, 12)]);
    assert_eq!(
        refused::<netrom::wire::Name, _>(wide),
        named("families[0].family", "256 is not 0 to 255")
    );
}

#[test]
fn a_datagram_holds_two_hundred_and_thirty_six_octets() {
    let send = |length: usize| v1::netrom::Send {
        source: Some(wire_id("KZ2X", 0)),
        destination: Some(wire_id("W1AW", 0)),
        family: Some(wire_family(0x0C, 0x0C)),
        info: Bytes::from(vec![0; length]),
    };
    assert_eq!(netrom::wire::Send::try_from(send(236)).unwrap().info.len(), 236);
    assert_eq!(
        refused::<netrom::wire::Send, _>(send(237)),
        named("info", "237 bytes is more than the 236 of a datagram")
    );
}

#[test]
fn a_backlog_is_one_to_a_thousand_and_twenty_four() {
    let bind = |backlog| v1::ax25::Bind {
        name: Some(v1::ax25::Name {
            station: Some(v1::ax25::Pattern { callsign: "KZ2X".to_owned(), ssid: None }),
            ports: vec![],
            pids: vec![],
            peers: vec![],
            digipeater: false,
            calls_only: false,
        }),
        backlog: Some(backlog),
        answer_time: None,
    };
    assert_eq!(refused::<Bind<Ax25>, _>(bind(0)), named("backlog", "0 is not 1 to 1024"));
    assert!(Bind::<Ax25>::try_from(bind(1024)).is_ok());
    assert_eq!(refused::<Bind<Ax25>, _>(bind(1025)), named("backlog", "1025 is not 1 to 1024"));
}

#[test]
fn a_circuit_is_of_packets_unless_a_stream_is_asked_for() {
    assert_eq!(Kind::of::<ax25::wire::Setting>(&[]), Kind::Packet);
    assert_eq!(Kind::of(&[ax25::wire::Setting::Stream(false)]), Kind::Packet);
    assert_eq!(Kind::of(&[ax25::wire::Setting::Stream(true)]), Kind::Stream);
    assert_eq!(Kind::of(&[netrom::wire::Setting::Stream(false)]), Kind::Packet);
    assert_eq!(Kind::of(&[netrom::wire::Setting::Stream(true)]), Kind::Stream);
    assert_eq!(Kind::of(&[rose::wire::Setting::Stream(false)]), Kind::Packet);
    assert_eq!(Kind::of(&[rose::wire::Setting::Stream(true)]), Kind::Stream);
}

#[test]
fn a_stream_is_under_one_pid() {
    use ax25::wire::Setting::{EveryPid, Pid, Stream};
    let refused = Settings::new(vec![Stream(true), EveryPid(true)]).unwrap_err();
    assert_eq!(refused.to_string(), "a stream and every PID");
    assert!(Settings::new(vec![Stream(true), EveryPid(false)]).is_ok());
    assert!(Settings::new(vec![Stream(false), EveryPid(true)]).is_ok());
    assert!(Settings::new(vec![Stream(true), Pid(ax25::wire::ClientPid::IP)]).is_ok());
}

#[test]
fn a_live_option_out_of_range_is_told_apart_from_a_malformed_request() {
    use v1::ax25::control::Request as R;
    let control = |request| v1::ax25::AttachRequest {
        message: Some(v1::ax25::attach_request::Message::Control(v1::ax25::Control {
            request: Some(request),
        })),
    };
    assert_eq!(
        AttachRequest::<Ax25>::try_from(control(R::SetOption(option(
            v1::ax25::option::Value::Paclen(0)
        )))),
        Err(Unfit::OutOfRange(Malformed::new("control.set_option.paclen", "0 is not 1 to 65535")))
    );
    assert_eq!(
        AttachRequest::<Ax25>::try_from(control(R::SetOption(v1::ax25::Option { value: None }))),
        Err(Unfit::Malformed(Malformed::absent("control.set_option.value")))
    );
    assert_eq!(
        AttachRequest::<Ax25>::try_from(control(R::GetOption(0))),
        Err(Unfit::Malformed(Malformed::new("control.get_option", "names no option")))
    );
    assert_eq!(
        AttachRequest::<Ax25>::try_from(control(R::GetOption(v1::ax25::OptionName::Paclen.into()))),
        Ok(AttachRequest::Control(Control::Get(v1::ax25::OptionName::Paclen)))
    );
}

#[test]
fn a_reset_asked_of_a_rose_circuit_has_a_cause_and_a_diagnostic_of_one_octet_each_or_neither() {
    let asked = |cause, diagnostic| {
        let request =
            v1::rose::control::Request::Reset(v1::rose::ResetRequest { cause, diagnostic });
        Control::<Rose>::try_from(v1::rose::Control { request: Some(request) })
    };
    let reset =
        |cause, diagnostic| Ok(Control::Reset(Some(rose::wire::Cause { cause, diagnostic })));
    assert_eq!(asked(None, None), Ok(Control::Reset(None)));
    assert_eq!(asked(Some(0x80), Some(9)), reset(0x80, 9));
    assert_eq!(asked(Some(0x80), None), reset(0x80, 0));
    assert_eq!(asked(None, Some(9)), reset(0, 9));
    let too_large = |field| Err(Unfit::Malformed(Malformed::new(field, "256 is not 0 to 255")));
    assert_eq!(asked(Some(256), None), too_large("reset.cause"));
    assert_eq!(asked(None, Some(256)), too_large("reset.diagnostic"));
}

fn x121() -> v1::rose::Address {
    v1::rose::Address { dnic: "2403".to_owned(), number: "110100".to_owned() }
}

#[test]
fn call_user_data_is_at_most_sixteen_octets() {
    let dial = |length: usize| v1::rose::Dial {
        destination: Some(x121()),
        called: None,
        via: vec![],
        options: vec![],
        user_data: Bytes::from(vec![0xCC; length]),
        calling_via: vec![],
    };
    assert_eq!(rose::wire::Dial::try_from(dial(16)).unwrap().user_data.len(), 16);
    assert_eq!(
        refused::<rose::wire::Dial, _>(dial(17)),
        named("user_data", "17 bytes is more than the 16 of call user data")
    );
}

fn rose_dial_via(called: &[&str], calling: &[&str]) -> v1::rose::Dial {
    let hops = |hops: &[&str]| hops.iter().map(|hop| wire_id(hop, 0)).collect();
    v1::rose::Dial {
        destination: Some(x121()),
        called: Some(wire_id("G4KLX", 0)),
        via: hops(called),
        options: vec![],
        user_data: Bytes::new(),
        calling_via: hops(calling),
    }
}

#[test]
fn a_rose_dial_names_the_digipeaters_on_each_side_of_the_call() {
    let wire = rose_dial_via(&["W7CCC"], &["W7AAA", "W7BBB"]);
    let dial = rose::wire::Dial::try_from(wire.clone()).unwrap();
    assert_eq!(dial.via.called()[..], [id("W7CCC")]);
    assert_eq!(dial.via.calling()[..], [id("W7AAA"), id("W7BBB")]);
    assert_eq!(v1::rose::Dial::from(dial), wire);
}

#[test]
fn a_rose_dial_with_no_digipeaters_is_direct() {
    let wire = rose_dial_via(&[], &[]);
    let dial = rose::wire::Dial::try_from(wire.clone()).unwrap();
    assert_eq!(dial.via, rose::wire::Digipeaters::DIRECT);
    assert_eq!(v1::rose::Dial::from(dial), wire);
}

#[test]
fn a_rose_dial_has_six_digipeaters_at_most_however_its_two_sides_divide_them() {
    let six = ["W7AAA", "W7BBB", "W7CCC", "W7DDD", "W7EEE", "W7FFF"];
    for on_the_called_side in [0, 3, 6] {
        let (called, calling) = six.split_at(on_the_called_side);
        let wire = rose_dial_via(called, calling);
        let dial = rose::wire::Dial::try_from(wire.clone()).unwrap();
        assert_eq!(v1::rose::Dial::from(dial), wire);
    }
}

#[test]
fn a_rose_dial_with_seven_digipeaters_is_refused() {
    let hops = ["W7AAA"; 7];
    assert_eq!(
        refused::<rose::wire::Dial, _>(rose_dial_via(&hops[..4], &hops[..3])),
        named("calling_via", "3 and the 4 of via are more than 6")
    );
    assert_eq!(
        refused::<rose::wire::Dial, _>(rose_dial_via(&hops, &[])),
        named("via", "7 is more than 6")
    );
    assert_eq!(
        refused::<rose::wire::Dial, _>(rose_dial_via(&[], &hops)),
        named("calling_via", "7 is more than 6")
    );
}

#[test]
fn a_rose_name_lists_an_identifier_once() {
    let name = |identifiers| v1::rose::Name {
        address: Some(x121()),
        ax25: Some(wire_id("IP", 0)),
        identifiers,
        calls_only: false,
    };
    let listing = |identifiers| rose::wire::Name::Station {
        address: "2403110100".parse::<crate::rose::Address>().unwrap(),
        ax25: Some(id("IP")),
        identifiers,
    };
    let both = rose::wire::Identifiers::new([0xCC, 0xCD]);
    assert_eq!(rose::wire::Name::try_from(name(vec![0xCD, 0xCC])), Ok(listing(both)));
    assert_eq!(rose::wire::Name::try_from(name(vec![])), Ok(listing(None)));
    assert_eq!(
        refused::<rose::wire::Name, _>(name(vec![0xCC, 0xCC])),
        named("identifiers[1]", "0xCC is listed twice")
    );
    assert_eq!(
        refused::<rose::wire::Name, _>(name(vec![256])),
        named("identifiers[0]", "256 is not 0 to 255")
    );
}

#[test]
fn each_ax25_option_has_its_name_and_number() {
    let options: Vec<_> =
        ax25::wire::Workaround::iter().map(|o| (o.to_string(), i32::from(o))).collect();
    assert_eq!(options, [("long_info_fields".into(), 1), ("segment_unnegotiated".into(), 2)]);
}

#[test]
fn each_way_a_link_opens_has_the_word_of_the_peers_block_and_its_number() {
    let openings: Vec<_> =
        ax25::wire::Opening::iter().map(|o| (o.to_string(), i32::from(o))).collect();
    let expected = [("v20".into(), 1), ("v20+".into(), 2), ("v22-".into(), 3), ("v22".into(), 4)];
    assert_eq!(openings, expected);
}

#[test]
fn a_neighbors_opening_that_is_unspecified_or_unknown_is_none() {
    let opening = |opening| {
        let neighbor = Some(wire_neighbor_with_max_calls(254));
        let status = v1::NeighborStatus { neighbor, opening, ..v1::NeighborStatus::default() };
        NeighborStatus::try_from(status).unwrap().opening
    };
    assert_eq!(opening(None), None);
    assert_eq!(opening(Some(0)), None);
    assert_eq!(opening(Some(3)), Some(ax25::wire::Opening::V22Minus));
    assert_eq!(opening(Some(5)), None);
}

#[test]
fn each_rose_option_has_its_name_and_number() {
    let options: Vec<_> =
        rose::wire::Workaround::iter().map(|o| (o.to_string(), i32::from(o))).collect();
    let expected = [
        ("long_data_packets".into(), 1),
        ("message_per_packet".into(), 2),
        ("nointerrupts".into(), 3),
        ("resend_after_reset".into(), 4),
        ("confirms_collisions".into(), 5),
    ];
    assert_eq!(options, expected);
}

#[test]
fn no_ax25_option_has_the_name_of_a_rose_option() {
    let ax25: BTreeSet<String> = ax25::wire::Workaround::iter().map(|o| o.to_string()).collect();
    let rose: BTreeSet<String> = rose::wire::Workaround::iter().map(|o| o.to_string()).collect();
    assert_eq!(ax25.intersection(&rose).collect::<Vec<_>>(), Vec::<&String>::new());
}

#[test]
fn a_neighbor_lists_each_option_of_each_kind_once() {
    let neighbor = |link_options, call_options| v1::Neighbor {
        port: "vhf".into(),
        address: Some(wire_id("K2ABC", 7)),
        link_options,
        call_options,
        ..v1::Neighbor::default()
    };
    let expected = NeighborOptions {
        link: BTreeSet::from([ax25::wire::Workaround::LongInfoFields]),
        call: BTreeSet::from([
            rose::wire::Workaround::LongDataPackets,
            rose::wire::Workaround::NoInterrupts,
        ]),
        no_diagnostics: false,
        dce_when_restarts_cross: false,
        calls_survive_link_reset: false,
    };
    let given = Neighbor::try_from(neighbor(vec![1], vec![3, 1])).unwrap();
    assert_eq!(given.options, expected);
    assert_eq!(v1::Neighbor::from(given), neighbor(vec![1], vec![1, 3]));

    let refusals = [
        (neighbor(vec![1, 1], vec![]), "link_options[1]", "long_info_fields is listed twice"),
        (neighbor(vec![0], vec![]), "link_options[0]", "0 names no option"),
        (neighbor(vec![1, 3], vec![]), "link_options[1]", "3 names no option"),
        (neighbor(vec![], vec![3, 3]), "call_options[1]", "nointerrupts is listed twice"),
        (neighbor(vec![], vec![0]), "call_options[0]", "0 names no option"),
        (neighbor(vec![], vec![5, 6]), "call_options[1]", "6 names no option"),
    ];
    for (given, place, why) in refusals {
        assert_eq!(refused::<Neighbor, _>(given), named(place, why));
    }
}

#[test]
fn a_neighbor_that_is_sent_no_diagnostic_packets_is_the_same_both_ways() {
    let wire = v1::Neighbor { no_diagnostics: true, ..wire_neighbor_with_max_calls(254) };
    let given = Neighbor::try_from(wire.clone()).unwrap();
    assert_eq!(
        given.options,
        NeighborOptions { no_diagnostics: true, ..NeighborOptions::default() }
    );
    assert_eq!(v1::Neighbor::from(given), wire);
}

#[test]
fn a_neighbor_that_is_the_dce_when_restarts_cross_is_the_same_both_ways() {
    let wire = v1::Neighbor { dce_when_restarts_cross: true, ..wire_neighbor_with_max_calls(254) };
    let given = Neighbor::try_from(wire.clone()).unwrap();
    assert_eq!(
        given.options,
        NeighborOptions { dce_when_restarts_cross: true, ..NeighborOptions::default() }
    );
    assert_eq!(v1::Neighbor::from(given), wire);
}

#[test]
fn a_neighbor_whose_calls_survive_a_link_reset_is_the_same_both_ways() {
    let wire = v1::Neighbor { calls_survive_link_reset: true, ..wire_neighbor_with_max_calls(254) };
    let given = Neighbor::try_from(wire.clone()).unwrap();
    assert_eq!(
        given.options,
        NeighborOptions { calls_survive_link_reset: true, ..NeighborOptions::default() }
    );
    assert_eq!(v1::Neighbor::from(given), wire);
}

#[test]
fn an_inp3_neighbor_is_given_a_limit_or_none_or_ten_seconds_and_never_zero() {
    use crate::netrom::wire::{Inp3Settings, NegativeLimit, NeighborSettings};
    use v1::netrom::inp3_settings::NegativeLimit as Wire;
    let given = |negative_limit| {
        let inp3 = Some(v1::netrom::Inp3Settings { negative_limit });
        NeighborSettings::try_from(v1::netrom::NeighborSettings { quality: None, inp3 })
    };
    let with = |negative_limit| NeighborSettings {
        quality: None,
        inp3: Some(Inp3Settings { negative_limit }),
    };
    let within = |seconds| Some(Wire::Within(prost_types::Duration { seconds, nanos: 0 }));
    let after = |seconds| NegativeLimit::after(Duration::from_secs(seconds)).unwrap();
    assert_eq!(given(None).unwrap(), with(after(10)));
    assert_eq!(given(within(30)).unwrap(), with(after(30)));
    let none = given(Some(Wire::None(v1::netrom::NoLimit {})));
    assert_eq!(none.unwrap(), with(NegativeLimit::NONE));
    assert_eq!(
        given(within(0)).unwrap_err().to_string(),
        "inp3.negative_limit: a time more than zero is expected"
    );
}

fn wire_neighbor_with_max_calls(max_calls: u32) -> v1::Neighbor {
    v1::Neighbor {
        port: "vhf".into(),
        address: Some(wire_id("K2ABC", 7)),
        max_calls: Some(max_calls),
        ..v1::Neighbor::default()
    }
}

#[test]
fn a_neighbors_channel_limit_is_the_same_both_ways() {
    let given = Neighbor::try_from(wire_neighbor_with_max_calls(254)).unwrap();
    assert_eq!(given.max_calls, MaxCalls::try_from(254).ok());
    assert_eq!(v1::Neighbor::from(given), wire_neighbor_with_max_calls(254));
}

#[test]
fn a_neighbors_channel_limit_out_of_range_is_refused() {
    assert_eq!(
        refused::<Neighbor, _>(wire_neighbor_with_max_calls(0)),
        named("max_calls", "a channel limit is 1 to 4095, not 0")
    );
    assert_eq!(
        refused::<Neighbor, _>(wire_neighbor_with_max_calls(4096)),
        named("max_calls", "a channel limit is 1 to 4095, not 4096")
    );
}

fn wire_neighbor_state() -> v1::rose::NeighborState {
    v1::rose::NeighborState {
        restarted: false,
        role: 2,
        restart_again_in: Some(secs(179)),
        out_of_order_for: Some(secs(299)),
        calls: 3,
    }
}

#[test]
fn a_rose_neighbors_state_is_the_same_both_ways_with_its_timers_running_and_not() {
    let asked = rose::wire::NeighborState {
        restarted: false,
        role: rose::wire::Role::Dce,
        restart_again_in: Some(Duration::from_secs(179)),
        out_of_order_for: Some(Duration::from_secs(299)),
        calls: 3,
    };
    assert_eq!(rose::wire::NeighborState::try_from(wire_neighbor_state()), Ok(asked));
    assert_eq!(v1::rose::NeighborState::from(asked), wire_neighbor_state());

    let wire = v1::rose::NeighborState {
        restarted: true,
        role: 1,
        restart_again_in: None,
        out_of_order_for: None,
        calls: 0,
    };
    let restarted = rose::wire::NeighborState {
        restarted: true,
        role: rose::wire::Role::Dte,
        restart_again_in: None,
        out_of_order_for: None,
        calls: 0,
    };
    assert_eq!(rose::wire::NeighborState::try_from(wire), Ok(restarted));
    assert_eq!(v1::rose::NeighborState::from(restarted), wire);
}

#[test]
fn a_rose_neighbors_state_out_of_range_is_refused_naming_the_field() {
    let state = wire_neighbor_state();
    for (wire, field, why) in [
        (v1::rose::NeighborState { role: 0, ..state }, "role", "is absent"),
        (v1::rose::NeighborState { role: 3, ..state }, "role", "3 is no role"),
    ] {
        assert_eq!(refused::<rose::wire::NeighborState, _>(wire), named(field, why));
    }
    let early = v1::rose::NeighborState { restart_again_in: Some(secs(-1)), ..state };
    assert_eq!(refused::<rose::wire::NeighborState, _>(early).0, "restart_again_in");
    let early = v1::rose::NeighborState { out_of_order_for: Some(secs(-1)), ..state };
    assert_eq!(refused::<rose::wire::NeighborState, _>(early).0, "out_of_order_for");
}

#[test]
fn a_rose_calls_status_is_the_same_both_ways_in_every_state() {
    use rose::wire::CallState::{
        AwaitingCallAccepted, AwaitingClearConfirmation, AwaitingResetConfirmation, DataTransfer,
    };
    let states = [
        (1, AwaitingCallAccepted),
        (2, DataTransfer),
        (3, AwaitingClearConfirmation),
        (4, AwaitingResetConfirmation),
    ];
    for (number, state) in states {
        for left in [None, Some(5)] {
            let wire = v1::rose::CallStatus {
                state: number,
                timer_left: left.map(secs),
                idle_left: left.map(|left| secs(left + 595)),
            };
            let status = rose::wire::CallStatus {
                state,
                timer_left: left.map(|_| Duration::from_secs(5)),
                idle_left: left.map(|_| Duration::from_secs(600)),
            };
            assert_eq!(rose::wire::CallStatus::try_from(wire), Ok(status));
            assert_eq!(v1::rose::CallStatus::from(status), wire);
        }
    }
}

#[test]
fn an_ax25_circuits_timers_are_the_same_both_ways_and_one_not_running_is_left_out() {
    let wire = v1::ax25::CallStatus {
        t1_left: Some(secs(3)),
        t2_left: Some(secs(1)),
        t3_left: Some(secs(180)),
        idle_left: Some(secs(600)),
        tries: 2,
    };
    let status = ax25::wire::CallStatus {
        t1_left: Some(Duration::from_secs(3)),
        t2_left: Some(Duration::from_secs(1)),
        t3_left: Some(Duration::from_secs(180)),
        idle_left: Some(Duration::from_secs(600)),
        tries: 2,
    };
    assert_eq!(ax25::wire::CallStatus::try_from(wire), Ok(status));
    assert_eq!(v1::ax25::CallStatus::from(status), wire);

    let none_run = ax25::wire::CallStatus {
        t1_left: None,
        t2_left: None,
        t3_left: None,
        idle_left: None,
        tries: 0,
    };
    assert_eq!(ax25::wire::CallStatus::try_from(v1::ax25::CallStatus::default()), Ok(none_run));
    assert_eq!(v1::ax25::CallStatus::from(none_run), v1::ax25::CallStatus::default());
}

#[test]
fn a_netrom_circuits_timers_are_the_same_both_ways_and_one_not_running_is_left_out() {
    let wire = v1::netrom::CallStatus {
        t1_left: Some(secs(40)),
        t2_left: Some(secs(1)),
        busy_left: Some(secs(30)),
        idle_left: Some(secs(900)),
        tries: 4,
    };
    let status = netrom::wire::CallStatus {
        t1_left: Some(Duration::from_secs(40)),
        t2_left: Some(Duration::from_secs(1)),
        busy_left: Some(Duration::from_secs(30)),
        idle_left: Some(Duration::from_secs(900)),
        tries: 4,
    };
    assert_eq!(netrom::wire::CallStatus::try_from(wire), Ok(status));
    assert_eq!(v1::netrom::CallStatus::from(status), wire);

    let none_run = netrom::wire::CallStatus {
        t1_left: None,
        t2_left: None,
        busy_left: None,
        idle_left: None,
        tries: 0,
    };
    assert_eq!(netrom::wire::CallStatus::try_from(v1::netrom::CallStatus::default()), Ok(none_run));
    assert_eq!(v1::netrom::CallStatus::from(none_run), v1::netrom::CallStatus::default());
}

#[test]
fn a_timer_with_less_than_no_time_left_is_refused_naming_the_timer() {
    let early = Some(secs(-1));
    let ax25 = v1::ax25::CallStatus::default();
    for (wire, field) in [
        (v1::ax25::CallStatus { t1_left: early, ..ax25 }, "t1_left"),
        (v1::ax25::CallStatus { t2_left: early, ..ax25 }, "t2_left"),
        (v1::ax25::CallStatus { t3_left: early, ..ax25 }, "t3_left"),
        (v1::ax25::CallStatus { idle_left: early, ..ax25 }, "idle_left"),
    ] {
        assert_eq!(refused::<ax25::wire::CallStatus, _>(wire).0, field);
    }
    let netrom = v1::netrom::CallStatus::default();
    for (wire, field) in [
        (v1::netrom::CallStatus { t1_left: early, ..netrom }, "t1_left"),
        (v1::netrom::CallStatus { t2_left: early, ..netrom }, "t2_left"),
        (v1::netrom::CallStatus { busy_left: early, ..netrom }, "busy_left"),
        (v1::netrom::CallStatus { idle_left: early, ..netrom }, "idle_left"),
    ] {
        assert_eq!(refused::<netrom::wire::CallStatus, _>(wire).0, field);
    }
}

#[test]
fn a_rose_calls_status_out_of_range_is_refused_naming_the_field() {
    let status = v1::rose::CallStatus { state: 2, timer_left: None, idle_left: None };
    for (state, why) in [(0, "is absent"), (5, "5 is no state of a call")] {
        let wire = v1::rose::CallStatus { state, ..status };
        assert_eq!(refused::<rose::wire::CallStatus, _>(wire), named("state", why));
    }
    let early = v1::rose::CallStatus { timer_left: Some(secs(-1)), ..status };
    assert_eq!(refused::<rose::wire::CallStatus, _>(early).0, "timer_left");
    let early = v1::rose::CallStatus { idle_left: Some(secs(-1)), ..status };
    assert_eq!(refused::<rose::wire::CallStatus, _>(early).0, "idle_left");
}

#[test]
fn a_rose_request_names_its_neighbor_and_channel_both_ways_and_no_channel_above_4095() {
    let through = v1::ax25::NeighborLinked {
        neighbor: Some(id("NJ7P").into()),
        link: Some(v1::Link {
            port: "vhf".to_owned(),
            medium: Some(v1::link::Medium::Wire(v1::Wire {})),
            bit_rate: 1200,
            largest_frame: 256,
        }),
        local: Some(id("KZ2X").into()),
    };
    let no_local = v1::ax25::NeighborLinked { local: None, ..through.clone() };
    assert_eq!(refused::<ax25::wire::NeighborLinked, _>(no_local), named("local", "is absent"));
    let wire = |lci| {
        let requested =
            v1::rose::Requested { through: Some(through.clone()), lci, random_number: None };
        let progress = Some(v1::rose::progress::Progress::Requested(requested));
        v1::rose::Progress { progress }
    };
    let requested = rose::wire::Progress::Requested(rose::wire::Requested {
        through: through.clone().try_into().unwrap(),
        lci: Lci::try_from(4095).unwrap(),
        random_number: None,
    });
    assert_eq!(rose::wire::Progress::try_from(wire(4095)), Ok(requested.clone()));
    assert_eq!(v1::rose::Progress::from(requested), wire(4095));
    let beyond = named("requested.lci", "4096 is not 0 to 4095");
    assert_eq!(refused::<rose::wire::Progress, _>(wire(4096)), beyond);
}

#[test]
fn a_rose_callers_channel_is_the_same_both_ways_and_none_is_above_4095() {
    let wire = rose_caller_through(&[]);
    let caller = rose::wire::Caller::try_from(wire.clone()).unwrap();
    assert_eq!(caller.lci, Lci::try_from(9).unwrap());
    assert_eq!(v1::rose::Caller::from(caller), wire);
    let beyond = v1::rose::Caller { lci: 4096, ..wire };
    assert_eq!(refused::<rose::wire::Caller, _>(beyond), named("lci", "4096 is not 0 to 4095"));
}

#[test]
fn a_rose_request_gives_its_random_number_both_ways_and_none_above_65535() {
    let through = rose_caller_through(&[]).through;
    let wire =
        |random_number| v1::rose::Requested { through: through.clone(), lci: 9, random_number };
    let largest = rose::wire::Requested::try_from(wire(Some(65_535))).unwrap();
    assert_eq!(largest.random_number, Some(65_535));
    assert_eq!(v1::rose::Requested::from(largest), wire(Some(65_535)));
    let without = rose::wire::Requested::try_from(wire(None)).unwrap();
    assert_eq!(without.random_number, None);
    assert_eq!(v1::rose::Requested::from(without), wire(None));
    let beyond = named("random_number", "65536 is not 0 to 65535");
    assert_eq!(refused::<rose::wire::Requested, _>(wire(Some(65_536))), beyond);
}

#[test]
fn a_rose_callers_random_number_is_the_same_both_ways_and_none_is_above_65535() {
    let wire = v1::rose::Caller { random_number: Some(0x01A5), ..rose_caller_through(&[]) };
    let caller = rose::wire::Caller::try_from(wire.clone()).unwrap();
    assert_eq!(caller.random_number, Some(0x01A5));
    assert_eq!(v1::rose::Caller::from(caller), wire);
    let beyond = v1::rose::Caller { random_number: Some(65_536), ..wire };
    let refusal = named("random_number", "65536 is not 0 to 65535");
    assert_eq!(refused::<rose::wire::Caller, _>(beyond), refusal);
}

#[test]
fn a_circuits_sequence_numbers_are_the_same_both_ways_and_none_is_above_255() {
    let since_heard = Some(secs(7));
    let wire = v1::Figures {
        since_heard,
        send_sequence: 255,
        receive_sequence: 3,
        acknowledged_sequence: 250,
        ..v1::Figures::default()
    };
    let figures = Figures::try_from(wire).unwrap();
    let expected = SequenceNumbers { send: 255, receive: 3, acknowledged: 250 };
    assert_eq!(figures.sequence, expected);
    assert_eq!(v1::Figures::from(figures), wire);

    let cases = [
        ("send_sequence", v1::Figures { send_sequence: 256, ..wire }),
        ("receive_sequence", v1::Figures { receive_sequence: 256, ..wire }),
        ("acknowledged_sequence", v1::Figures { acknowledged_sequence: 256, ..wire }),
    ];
    for (field, beyond) in cases {
        assert_eq!(refused::<Figures, _>(beyond), named(field, "256 is not 0 to 255"));
    }
}

fn wire_switched_side() -> v1::rose::SwitchedSide {
    v1::rose::SwitchedSide {
        neighbor: Some(id("N0L").into()),
        port: "vhf".to_owned(),
        lci: 4095,
        station: Some(v1::rose::Station {
            address: Some(v1::rose::Address {
                dnic: "2080".to_owned(),
                number: "123456".to_owned(),
            }),
            ax25: Some(id("N7LEM").into()),
        }),
    }
}

fn wire_switched_call() -> v1::rose::SwitchedCall {
    v1::rose::SwitchedCall {
        calling: Some(wire_switched_side()),
        called: None,
        since: Some(prost_types::Timestamp { seconds: 1_766_400_000, nanos: 0 }),
    }
}

#[test]
fn a_switched_call_with_one_side_left_is_the_same_both_ways() {
    let calling = rose::wire::SwitchedSide {
        neighbor: id("N0L"),
        port: "vhf".parse::<port::Name>().unwrap(),
        lci: Lci::try_from(4095).unwrap(),
        station: rose::wire::Party {
            address: "2080123456".parse::<crate::rose::Address>().unwrap(),
            ax25: Some(id("N7LEM")),
        },
    };
    let call = rose::wire::SwitchedCall {
        calling: Some(calling),
        called: None,
        since: jiff::Timestamp::constant(1_766_400_000, 0),
    };
    assert_eq!(rose::wire::SwitchedCall::try_from(wire_switched_call()), Ok(call.clone()));
    assert_eq!(v1::rose::SwitchedCall::from(call), wire_switched_call());
}

#[test]
fn a_switched_call_out_of_range_is_refused_naming_the_field() {
    let side = wire_switched_side();
    for (wire, field, why) in [
        (v1::rose::SwitchedSide { lci: 4096, ..side.clone() }, "lci", "4096 is not 0 to 4095"),
        (v1::rose::SwitchedSide { neighbor: None, ..side.clone() }, "neighbor", "is absent"),
        (v1::rose::SwitchedSide { station: None, ..side.clone() }, "station", "is absent"),
    ] {
        assert_eq!(refused::<rose::wire::SwitchedSide, _>(wire), named(field, why));
    }
    let call = wire_switched_call();
    let neither = v1::rose::SwitchedCall { calling: None, ..call.clone() };
    assert_eq!(refused::<rose::wire::SwitchedCall, _>(neither), named("calling", "is absent"));
    let undated = v1::rose::SwitchedCall { since: None, ..call };
    assert_eq!(refused::<rose::wire::SwitchedCall, _>(undated), named("since", "is absent"));
}

fn wire_neighbor_link() -> v1::ax25::NeighborLink {
    v1::ax25::NeighborLink {
        neighbor: Some(id("W1AW").into()),
        port: "vhf".to_owned(),
        local: Some(id("NJ7P-2").into()),
        via: vec![id("RELAY").into()],
        effective: Some(v1::ax25::Effective {
            version: v1::ax25::Version::Version20.into(),
            modulus: v1::ax25::Modulus::Modulus8.into(),
            window: 4,
            n1: 256,
            paclen: 256,
            pid: 0xCF,
            compression: false,
        }),
        round_trip: Some(prost_types::Duration { seconds: 6, nanos: 0 }),
        send_sequence: 5,
        receive_sequence: 3,
        acknowledged_sequence: 2,
        call: Some(v1::ax25::CallStatus {
            t1_left: Some(prost_types::Duration { seconds: 4, nanos: 0 }),
            t2_left: None,
            t3_left: Some(prost_types::Duration { seconds: 180, nanos: 0 }),
            idle_left: None,
            tries: 2,
        }),
    }
}

#[test]
fn a_link_to_a_neighbor_is_the_same_both_ways() {
    let link = ax25::wire::NeighborLink {
        neighbor: id("W1AW"),
        port: "vhf".parse::<port::Name>().unwrap(),
        local: id("NJ7P-2"),
        via: ax25::wire::Path::new(vec![id("RELAY")]).unwrap(),
        effective: Some(ax25::wire::Effective {
            version: Some(Version::V2_0),
            modulus: Some(Modulus::Mod8),
            window: 4,
            n1: 256,
            paclen: 256,
            pid: 0xCF,
            compression: false,
        }),
        round_trip: Some(Duration::from_secs(6)),
        sequence: SequenceNumbers { send: 5, receive: 3, acknowledged: 2 },
        call: Some(ax25::wire::CallStatus {
            t1_left: Some(Duration::from_secs(4)),
            t2_left: None,
            t3_left: Some(Duration::from_secs(180)),
            idle_left: None,
            tries: 2,
        }),
    };
    assert_eq!(ax25::wire::NeighborLink::try_from(wire_neighbor_link()), Ok(link.clone()));
    assert_eq!(v1::ax25::NeighborLink::from(link), wire_neighbor_link());
}

#[test]
fn a_link_to_a_neighbor_with_no_neighbor_is_refused() {
    let link = v1::ax25::NeighborLink { neighbor: None, ..wire_neighbor_link() };
    assert_eq!(refused::<ax25::wire::NeighborLink, _>(link), named("neighbor", "is absent"));
}

#[test]
fn a_link_to_a_neighbor_with_no_local_address_is_refused() {
    let link = v1::ax25::NeighborLink { local: None, ..wire_neighbor_link() };
    assert_eq!(refused::<ax25::wire::NeighborLink, _>(link), named("local", "is absent"));
}

#[test]
fn a_link_to_a_neighbor_with_a_sequence_number_past_255_is_refused() {
    let link = v1::ax25::NeighborLink { send_sequence: 256, ..wire_neighbor_link() };
    let why = named("send_sequence", "256 is not 0 to 255");
    assert_eq!(refused::<ax25::wire::NeighborLink, _>(link), why);
}

#[test]
fn two_rose_routes_are_the_same_as_far_as_the_mask_through_one_neighbor_and_port() {
    let route = |prefix: &str, digits: u32, neighbor: &str, port: &str| rose::wire::Route {
        prefix: prefix.parse::<crate::rose::Address>().unwrap(),
        digits: Bounded::new(digits).unwrap(),
        neighbor: id(neighbor),
        port: port.parse::<port::Name>().unwrap(),
    };
    let given = route("3100000000", 2, "K2ABC-7", "vhf");
    assert!(given.same_as(&route("3199000000", 2, "K2ABC-7", "vhf")));
    for other in [
        route("3200000000", 2, "K2ABC-7", "vhf"),
        route("3100000000", 3, "K2ABC-7", "vhf"),
        route("3100000000", 2, "K2ABC-8", "vhf"),
        route("3100000000", 2, "K2ABC-7", "hf"),
    ] {
        assert!(!given.same_as(&other), "{other:?}");
    }
}

#[test]
fn a_named_rose_node_has_both_its_addresses() {
    let named_node = v1::rose::NamedNode {
        address: Some(v1::rose::Address { dnic: "2080".to_owned(), number: "175526".to_owned() }),
        ax25: Some(id("F6BVP-10").into()),
    };
    assert_eq!(
        rose::wire::NamedNode::try_from(named_node.clone()),
        Ok(rose::wire::NamedNode {
            ax25: id("F6BVP-10"),
            address: "2080175526".parse::<crate::rose::Address>().unwrap(),
        })
    );
    let nowhere = v1::rose::NamedNode { address: None, ..named_node.clone() };
    assert_eq!(refused::<rose::wire::NamedNode, _>(nowhere), named("address", "is absent"));
    let nameless = v1::rose::NamedNode { ax25: None, ..named_node };
    assert_eq!(refused::<rose::wire::NamedNode, _>(nameless), named("ax25", "is absent"));
}

#[test]
fn a_rose_paclen_is_at_most_the_largest_packet() {
    let paclen = |n| v1::rose::Option { value: Some(v1::rose::option::Value::Paclen(n)) };
    let longest = rose::wire::Setting::Paclen(Bounded::new(32_639).unwrap());
    assert_eq!(rose::wire::Setting::try_from(paclen(32_639)), Ok(longest));
    assert_eq!(
        refused::<rose::wire::Setting, _>(paclen(32_640)),
        named("paclen", "32640 is not 1 to 32639")
    );
    assert_eq!(
        refused::<rose::wire::Setting, _>(paclen(0)),
        named("paclen", "0 is not 1 to 32639")
    );
}

#[test]
fn a_rose_name_may_leave_its_ax25_address_unset() {
    let address = "2403110100".parse::<crate::rose::Address>().unwrap();
    let name = |ax25| v1::rose::Name {
        address: Some(x121()),
        ax25,
        identifiers: vec![0xCC],
        calls_only: false,
    };
    let identifiers = rose::wire::Identifiers::new([0xCC]);

    let alone = rose::wire::Name::try_from(name(None)).unwrap();
    let named_alone =
        rose::wire::Name::Station { address, ax25: None, identifiers: identifiers.clone() };
    assert_eq!(alone, named_alone);
    assert_eq!(v1::rose::Name::from(alone), name(None));

    let with_callsign = rose::wire::Name::try_from(name(Some(wire_id("IP", 0)))).unwrap();
    let named_with = rose::wire::Name::Station { address, ax25: Some(id("IP")), identifiers };
    assert_eq!(with_callsign, named_with);
    assert_eq!(v1::rose::Name::from(with_callsign), name(Some(wire_id("IP", 0))));

    let unaddressed = v1::rose::Name { address: None, ..name(Some(wire_id("IP", 0))) };
    assert_eq!(refused::<rose::wire::Name, _>(unaddressed), named("address", "is absent"));
}

#[test]
fn a_rose_name_that_calls_are_only_placed_from_is_a_callsign_at_an_address_and_lists_nothing() {
    let address = "2403110100".parse::<crate::rose::Address>().unwrap();
    let wire = v1::rose::Name {
        address: Some(x121()),
        ax25: Some(wire_id("NJ7P", 0)),
        identifiers: vec![],
        calls_only: true,
    };
    let name = rose::wire::Name::CallsOnly(rose::wire::Station { address, ax25: id("NJ7P") });
    assert_eq!(v1::rose::Name::from(name.clone()), wire);
    assert_eq!(rose::wire::Name::try_from(wire.clone()), Ok(name));

    let nobody = v1::rose::Name { ax25: None, ..wire.clone() };
    assert_eq!(refused::<rose::wire::Name, _>(nobody), named("ax25", "is absent"));
    let listing = v1::rose::Name { identifiers: vec![0xCC], ..wire };
    assert_eq!(
        refused::<rose::wire::Name, _>(listing),
        named("identifiers", "an endpoint that only places calls lists no identifiers")
    );
}

fn arngll_name(protocols: Vec<u32>) -> v1::arngll::Name {
    v1::arngll::Name {
        address: Some(v1::arngll::Address { address: "KZ2X".to_owned() }),
        port: "uhf".to_owned(),
        groups: vec![],
        protocols,
    }
}

#[test]
fn an_arngll_name_lists_a_protocol_once() {
    let listed = arngll::wire::Name::try_from(arngll_name(vec![5, 4])).unwrap().protocols.unwrap();
    assert_eq!(listed.iter().map(|protocol| protocol.get()).collect::<Vec<_>>(), [4, 5]);
    assert_eq!(arngll::wire::Name::try_from(arngll_name(vec![])).unwrap().protocols, None);
    assert_eq!(
        refused::<arngll::wire::Name, _>(arngll_name(vec![4, 4])),
        named("protocols[1]", "4 is listed twice")
    );
}

fn wire_arngll_send() -> v1::arngll::Send {
    v1::arngll::Send {
        port: "uhf".to_owned(),
        source: Some(v1::arngll::Address { address: "KZ2X".to_owned() }),
        destination: Some(v1::arngll::Destination {
            to: Some(v1::arngll::destination::To::AllStations(v1::arngll::AllStations {})),
        }),
        relay: None,
        acknowledge: None,
        payload: Bytes::new(),
        mode: None,
        protocol: None,
    }
}

#[test]
fn protocol_zero_is_no_protocol() {
    assert_eq!(
        refused::<arngll::wire::Name, _>(arngll_name(vec![0])),
        named("protocols[0]", "0 is not 1 to 2097151")
    );
    let send = v1::arngll::Send { protocol: Some(0), ..wire_arngll_send() };
    assert_eq!(refused::<arngll::wire::Send, _>(send), named("protocol", "0 is not 1 to 2097151"));
}

fn arngll_send_in(framing: v1::Framing) -> v1::arngll::Send {
    let mode =
        v1::LinkMode { modulation: v1::Modulation::G3ruh9600.into(), framing: framing.into() };
    v1::arngll::Send { mode: Some(mode), ..wire_arngll_send() }
}

#[test]
fn an_arngll_packet_may_name_hdlc_with_a_modulation() {
    let send = arngll_send_in(v1::Framing::Hdlc);
    let parsed = arngll::wire::Send::try_from(send.clone()).unwrap();
    let hdlc = arngll::link::Mode {
        modulation: Modulation::G3ruh9600,
        framing: arngll::link::Framing::Hdlc,
    };
    assert_eq!(parsed.mode, Some(hdlc));
    assert_eq!(v1::arngll::Send::from(parsed), send);
}

#[test]
fn an_arngll_packet_that_names_another_framing_or_a_mode_without_one_is_refused() {
    let refused_in = |framing| refused::<arngll::wire::Send, _>(arngll_send_in(framing));
    let because = |why| named("mode.framing", why);
    let fx25 = because("an ARNGLL frame cannot be sent in FX25");
    let il2p = because("an ARNGLL frame cannot be sent in IL2P");
    let il2pc = because("an ARNGLL frame cannot be sent in IL2PC");
    let ieee802154 = because("an ARNGLL frame cannot be sent in IEEE802154");
    assert_eq!(refused_in(v1::Framing::Fx25), fx25);
    assert_eq!(refused_in(v1::Framing::Il2p), il2p);
    assert_eq!(refused_in(v1::Framing::Il2pc), il2pc);
    assert_eq!(refused_in(v1::Framing::Ieee802154), ieee802154);
    assert_eq!(refused_in(v1::Framing::Unspecified), because("is absent"));
}

#[test]
fn an_arngll_mode_is_the_link_mode_of_its_modulation_and_hdlc() {
    let arngll =
        arngll::link::Mode { modulation: Modulation::Qpsk, framing: arngll::link::Framing::Hdlc };
    assert_eq!(Mode::from(arngll), Mode { modulation: Modulation::Qpsk, framing: Framing::Hdlc });
}

#[test]
fn a_rose_clear_carries_its_cause_and_diagnostic() {
    let ringing = v1::rose::Ringing { descriptor: Bytes::from_static(b"r") };
    let reject = |cause| v1::rose::Reject {
        call: Some(v1::rose::reject::Call::Ringing(ringing.clone())),
        clear: Some(v1::rose::Clear { cause, diagnostic: 120 }),
    };
    assert_eq!(
        Reject::<Rose>::try_from(reject(5)).unwrap().clear,
        Some(rose::wire::Cause { cause: 5, diagnostic: 120 })
    );
    assert_eq!(
        refused::<Reject<Rose>, _>(reject(256)),
        named("clear.cause", "256 is not 0 to 255")
    );
}

#[test]
fn a_dm_with_all_we_sent_acknowledged_is_a_reason_of_its_own() {
    let closed = |reason| v1::ax25::AttachEvent {
        event: Some(v1::ax25::attach_event::Event::Closed(v1::ax25::Closed {
            cause: Some(v1::ax25::closed::Cause::Ax25(v1::ax25::Ended { reason })),
        })),
    };
    let heard = AttachEvent::<Ax25>::Closed(Cause::Protocol(ax25::wire::Ended::DmAllAcknowledged));
    assert_eq!(AttachEvent::<Ax25>::try_from(closed(7)), Ok(heard.clone()));
    assert_eq!(v1::ax25::AttachEvent::from(heard), closed(7));
}

#[test]
fn a_numbered_event_keeps_its_number_and_cause() {
    let closed = v1::ax25::AttachEvent {
        event: Some(v1::ax25::attach_event::Event::Closed(v1::ax25::Closed {
            cause: Some(v1::ax25::closed::Cause::Ax25(v1::ax25::Ended { reason: 1 })),
        })),
    };
    assert_eq!(
        AttachEvent::<Ax25>::try_from(closed),
        Ok(AttachEvent::Closed(Cause::Protocol(ax25::wire::Ended::Disconnected)))
    );
    let causeless = v1::ax25::AttachEvent {
        event: Some(v1::ax25::attach_event::Event::Closed(v1::ax25::Closed { cause: None })),
    };
    assert_eq!(refused::<AttachEvent<Ax25>, _>(causeless), named("closed.cause", "is absent"));
}

#[test]
fn a_failed_answer_says_whose_reason_it_is() {
    let failed = Outcome::<Netrom>::Failed(Cause::Local(Local::Unanswered));
    assert_eq!(
        v1::netrom::Answered::from(failed),
        v1::netrom::Answered {
            outcome: Some(v1::netrom::answered::Outcome::Failed(v1::netrom::Failed {
                cause: Some(v1::netrom::failed::Cause::Local(v1::Local { reason: 5 })),
            })),
        }
    );
}

fn information(modulus: Option<i32>, command: bool) -> v1::ax25::Frame {
    v1::ax25::Frame {
        destination: Some(wire_id("W1AW", 0)),
        source: Some(wire_id("KZ2X", 7)),
        via: vec![],
        command,
        control: Some(v1::ax25::FrameControl {
            kind: Some(v1::ax25::frame_control::Kind::I(v1::ax25::Information {
                ns: 2,
                nr: 5,
                poll: true,
            })),
        }),
        modulus,
        pid: Some(0xF0),
        info: Bytes::from_static(b"hi"),
    }
}

#[test]
fn a_raw_frame_gives_its_modulus_and_a_monitored_one_may_not() {
    let modulus8 = Some(v1::ax25::Modulus::Modulus8.into());
    let frame = Frame {
        src: id("KZ2X-7"),
        dst: id("W1AW"),
        via: vec![],
        control: ControlField::I {
            ns: Seq::new(2, Modulus::Mod8).unwrap(),
            nr: Seq::new(5, Modulus::Mod8).unwrap(),
            poll: Poll::Poll,
        },
        pid: Some(Pid::from(0xF0)),
        info: Bytes::from_static(b"hi"),
    };
    assert_eq!(Frame::try_from(information(modulus8, true)), Ok(frame.clone()));
    assert_eq!(refused::<Frame, _>(information(None, true)), named("modulus", "is absent"));
    assert_eq!(
        refused::<Frame, _>(information(modulus8, false)),
        named("command", "an I frame is a command")
    );
    let no_pid = v1::ax25::Frame { pid: None, ..information(modulus8, true) };
    assert_eq!(refused::<Frame, _>(no_pid), named("pid", "is absent"));
    let sabm = v1::ax25::FrameControl {
        kind: Some(v1::ax25::frame_control::Kind::U(v1::ax25::Unnumbered {
            kind: v1::ax25::unnumbered::Kind::Sabm.into(),
            poll_final: true,
        })),
    };
    let sabm = v1::ax25::Frame { control: Some(sabm), ..information(None, true) };
    assert_eq!(refused::<Frame, _>(sabm), named("pid", "only an I or UI frame has one"));
    let seen = Seen { frame, modulus_known: false };
    assert_eq!(Seen::try_from(information(None, true)), Ok(seen.clone()));
    assert_eq!(v1::ax25::Frame::from(seen), information(None, true));
}

#[test]
fn a_monitor_request_asks_for_something() {
    assert_eq!(
        refused::<Watch, _>(v1::MonitorRequest::default()),
        named("frames", "neither frames nor stations heard")
    );
}

#[test]
fn a_listen_event_names_the_call_it_is_about() {
    let unanswered = v1::rose::ListenEvent {
        event: Some(v1::rose::listen_event::Event::Unanswered(v1::rose::Unanswered {
            ringing: None,
        })),
    };
    assert_eq!(
        refused::<ListenEvent<Rose>, _>(unanswered),
        named("unanswered.ringing", "is absent")
    );
}

#[test]
fn an_identity_names_the_field_that_is_wrong_in_it() {
    let request = v1::ConfigureRequest {
        identity: Some(v1::Identity {
            ports: vec![
                v1::PortIdentity { port: "vhf".to_owned(), ..Default::default() },
                v1::PortIdentity {
                    port: "uhf".to_owned(),
                    digipeat: vec![wire_id("KZ2X", 0), wire_id("", 0)],
                    address: None,
                },
            ],
            ..Default::default()
        }),
        expected_generation: None,
    };
    assert_eq!(
        Configure::try_from(request).unwrap_err().field(),
        "identity.ports[1].digipeat[1].callsign"
    );
}

#[test]
fn a_netrom_node_lists_each_further_address_of_the_stations_once() {
    let given = v1::netrom::Node {
        id: Some(wire_id("KZ2X", 3)),
        alias: None,
        addresses: vec![wire_id("KZ2X", 5), wire_id("KZ2X", 3), wire_id("KZ2X", 5)],
    };
    let node = netrom::wire::Node::try_from(given).unwrap();
    assert_eq!(node.addresses, BTreeSet::from([id("KZ2X-3"), id("KZ2X-5")]));
    assert_eq!(v1::netrom::Node::from(node).addresses, [wire_id("KZ2X", 3), wire_id("KZ2X", 5)]);
}

#[test]
fn a_netrom_node_says_which_further_address_is_wrong() {
    let given = v1::netrom::Node {
        id: Some(wire_id("KZ2X", 3)),
        alias: None,
        addresses: vec![wire_id("KZ2X", 5), wire_id("", 0)],
    };
    assert_eq!(netrom::wire::Node::try_from(given).unwrap_err().field(), "addresses[1].callsign");
}

#[test]
fn descriptors_are_not_shown() {
    let circuit = Circuit::<Ax25>::new(Bytes::from_static(b"secret"));
    assert_eq!(format!("{circuit:?}"), "Circuit");
    let client = Client::new(Bytes::from_static(b"secret")).unwrap();
    assert_eq!(format!("{client:?}"), "Client");
}

#[test]
fn the_providers_pids_are_not_a_clients() {
    for (pid, owner) in [(0x01, "ROSE"), (0x08, "segmentation"), (0xCF, "NET/ROM")] {
        assert_eq!(
            ClientPid::try_from(pid),
            Err(Malformed::new("pid", format!("{pid:#04X} is the provider's ({owner})")))
        );
    }
    assert_eq!(ClientPid::try_from(0xF0), Ok(ClientPid::TEXT));
    assert_eq!(ClientPid::try_from(0xCE).map(u8::from), Ok(0xCE));
}

fn wire_name(pids: Vec<u32>, peers: Vec<v1::ax25::Address>) -> v1::ax25::Name {
    v1::ax25::Name {
        station: Some(v1::ax25::Pattern { callsign: "KZ2X".to_owned(), ssid: Some(7) }),
        ports: vec![],
        pids,
        peers,
        digipeater: false,
        calls_only: false,
    }
}

fn lists(name: ax25::wire::Name) -> Option<ax25::wire::Listed> {
    match name.role {
        ax25::wire::Role::Station { lists, .. } => lists,
        other => panic!("{other:?} lists no PIDs"),
    }
}

#[test]
fn a_name_lists_pids_and_never_the_providers() {
    let name = ax25::wire::Name::try_from(wire_name(vec![0xCD, 0xCC], vec![])).unwrap();
    let pids: Vec<u8> = lists(name).unwrap().pids.iter().map(u8::from).collect();
    assert_eq!(pids, [0xCC, 0xCD]);
    assert_eq!(lists(ax25::wire::Name::try_from(wire_name(vec![], vec![])).unwrap()), None);
    for (pid, owner) in [(0x01, "ROSE"), (0x08, "segmentation"), (0xCF, "NET/ROM")] {
        assert_eq!(
            refused::<ax25::wire::Name, _>(wire_name(vec![pid], vec![])),
            named("pids[0]", &format!("{pid:#04X} is the provider's ({owner})"))
        );
    }
}

#[test]
fn a_name_lists_a_pid_once() {
    assert_eq!(
        refused::<ax25::wire::Name, _>(wire_name(vec![0xCC, 0xCD, 0xCC], vec![])),
        named("pids[2]", "0xCC is listed twice")
    );
}

#[test]
fn peers_are_named_only_with_pids() {
    let w1aw = wire_id("W1AW", 5);
    assert_eq!(
        refused::<ax25::wire::Name, _>(wire_name(vec![], vec![w1aw.clone()])),
        named("peers", "the name lists no PID")
    );
    let name = ax25::wire::Name::try_from(wire_name(vec![0xCC], vec![w1aw])).unwrap();
    assert_eq!(lists(name).unwrap().peers, [id("W1AW-5")]);
}

fn wire_digipeater(ssid: Option<u32>) -> v1::ax25::Name {
    v1::ax25::Name {
        station: Some(v1::ax25::Pattern { callsign: "NJ7P".to_owned(), ssid }),
        ports: vec!["vhf".to_owned()],
        pids: vec![],
        peers: vec![],
        digipeater: true,
        calls_only: false,
    }
}

#[test]
fn a_digipeater_is_named_by_a_whole_address_on_its_ports_both_ways() {
    let name = ax25::wire::Name::digipeater(id("NJ7P"), vec!["vhf".parse::<port::Name>().unwrap()]);
    assert_eq!(v1::ax25::Name::from(name.clone()), wire_digipeater(Some(0)));
    assert_eq!(ax25::wire::Name::try_from(wire_digipeater(Some(0))), Ok(name));
}

#[test]
fn a_digipeater_names_its_ssid_and_lists_no_pids_and_no_peers() {
    assert_eq!(
        refused::<ax25::wire::Name, _>(wire_digipeater(None)),
        named("station.ssid", "a digipeater names a whole address")
    );
    let listing = v1::ax25::Name { pids: vec![0xCC], ..wire_digipeater(Some(0)) };
    assert_eq!(
        refused::<ax25::wire::Name, _>(listing),
        named("pids", "a digipeater lists no PIDs")
    );
    let expecting = v1::ax25::Name { peers: vec![wire_id("W1AW", 0)], ..wire_digipeater(Some(0)) };
    assert_eq!(
        refused::<ax25::wire::Name, _>(expecting),
        named("peers", "a digipeater names no peers")
    );
}

fn wire_calls_only(ssid: Option<u32>) -> v1::ax25::Name {
    v1::ax25::Name { digipeater: false, calls_only: true, ..wire_digipeater(ssid) }
}

#[test]
fn a_name_that_calls_are_only_placed_from_is_a_whole_address_on_its_ports_both_ways() {
    let name = ax25::wire::Name::calls_only(id("NJ7P"), vec!["vhf".parse::<port::Name>().unwrap()]);
    assert_eq!(v1::ax25::Name::from(name.clone()), wire_calls_only(Some(0)));
    assert_eq!(ax25::wire::Name::try_from(wire_calls_only(Some(0))), Ok(name));
}

#[test]
fn a_name_that_calls_are_only_placed_from_lists_nothing_and_is_no_digipeater() {
    assert_eq!(
        refused::<ax25::wire::Name, _>(wire_calls_only(None)),
        named("station.ssid", "an endpoint that only places calls names a whole address")
    );
    let listing = v1::ax25::Name { pids: vec![0xCC], ..wire_calls_only(Some(0)) };
    assert_eq!(
        refused::<ax25::wire::Name, _>(listing),
        named("pids", "an endpoint that only places calls lists no PIDs")
    );
    let expecting = v1::ax25::Name { peers: vec![wire_id("W1AW", 0)], ..wire_calls_only(Some(0)) };
    assert_eq!(
        refused::<ax25::wire::Name, _>(expecting),
        named("peers", "an endpoint that only places calls names no peers")
    );
    let both = v1::ax25::Name { digipeater: true, ..wire_calls_only(Some(0)) };
    assert_eq!(
        refused::<ax25::wire::Name, _>(both),
        named("calls_only", "a digipeater answers calls")
    );
}

fn wire_dial_for(source: &str, behind: &[&str], via: &[&str]) -> v1::ax25::Dial {
    let address = |call: &&str| v1::ax25::Address::from(id(call));
    v1::ax25::Dial {
        ssid: None,
        via: via.iter().map(address).collect(),
        source: Some(address(&source)),
        behind: behind.iter().map(address).collect(),
        ..wire_dial()
    }
}

#[test]
fn a_call_placed_for_another_station_names_it_and_the_digipeaters_behind_both_ways() {
    let message = wire_dial_for("W2VY", &["617385", "3020"], &["K1ABC"]);
    let dial = ax25::wire::Dial::try_from(message.clone()).unwrap();
    let behalf = ax25::wire::Behalf { source: id("W2VY"), behind: vec![id("617385"), id("3020")] };
    assert_eq!(dial.behalf, Some(behalf));
    assert_eq!(dial.via, Path::new(vec![id("K1ABC")]).unwrap());
    assert_eq!(v1::ax25::Dial::from(dial), message);
}

#[test]
fn digipeaters_behind_come_only_with_a_source() {
    let behind = v1::ax25::Dial { source: None, ..wire_dial_for("W2VY", &["3020"], &[]) };
    assert_eq!(refused::<ax25::wire::Dial, _>(behind), named("behind", "the call names no source"));
}

#[test]
fn behind_the_endpoints_address_and_via_are_eight_digipeaters_at_most() {
    let behind = ["B1", "B2", "B3", "B4"];
    let eight = wire_dial_for("W2VY", &behind, &["V1", "V2", "V3"]);
    assert!(ax25::wire::Dial::try_from(eight).is_ok());
    let nine = wire_dial_for("W2VY", &behind, &["V1", "V2", "V3", "V4"]);
    assert_eq!(
        refused::<ax25::wire::Dial, _>(nine),
        named("behind", "behind, the endpoint's address and via are 9 digipeaters, more than 8")
    );
}

#[test]
fn a_caller_through_a_digipeater_says_what_followed_it_both_ways() {
    let caller = v1::ax25::Caller {
        remote: Some(wire_id("W1AW", 0)),
        local: Some(wire_id("VE7APU", 0)),
        via: vec![],
        link: Some(v1::Link {
            port: "vhf".to_owned(),
            medium: Some(v1::link::Medium::Wire(v1::Wire {})),
            bit_rate: 1200,
            largest_frame: 256,
        }),
        version: v1::ax25::Version::Version20.into(),
        rides_link: false,
        pid: 0xF0,
        behind: vec![wire_id("175520", 0), wire_id("2080", 0)],
    };
    let typed = ax25::wire::Caller::try_from(caller.clone()).unwrap();
    assert_eq!(typed.behind, Path::new(vec![id("175520"), id("2080")]).unwrap());
    assert_eq!(v1::ax25::Caller::from(typed), caller);
}

fn rose_caller_through(called: &[&str]) -> v1::rose::Caller {
    let party =
        |callsign| v1::rose::Station { address: Some(x121()), ax25: Some(wire_id(callsign, 0)) };
    v1::rose::Caller {
        remote: Some(party("W1AW")),
        local: Some(party("VE7APU")),
        via: vec![wire_id("W7AAA", 0)],
        through: Some(v1::ax25::NeighborLinked {
            neighbor: Some(wire_id("NJ7P", 0)),
            link: Some(v1::Link {
                port: "vhf".to_owned(),
                medium: Some(v1::link::Medium::Wire(v1::Wire {})),
                bit_rate: 1200,
                largest_frame: 256,
            }),
            local: Some(wire_id("KZ2X", 0)),
        }),
        user_data: Bytes::new(),
        lci: 9,
        random_number: None,
        called_via: called.iter().map(|hop| wire_id(hop, 0)).collect(),
    }
}

#[test]
fn ax25_n2_is_1_to_31() {
    use v1::ax25::option::Value as V;
    for (n, tries) in [(1, N2::new(1).unwrap()), (31, N2::new(31).unwrap())] {
        let setting = ax25::wire::Setting::try_from(option(V::N2(n)));
        assert_eq!(setting, Ok(ax25::wire::Setting::N2(tries)));
    }
    for (n, why) in
        [(0, "0 is not 1 to 31"), (32, "32 is not 1 to 31"), (257, "257 is not 1 to 31")]
    {
        let refused = refused::<ax25::wire::Setting, _>(option(V::N2(n)));
        assert_eq!(refused, named("n2", why));
    }
}

#[test]
fn ax25_t1_and_t2_are_five_minutes_at_most_and_t3_and_idle_a_day() {
    use v1::ax25::option::Value as V;
    let minutes = Duration::from_secs(300);
    let day = Duration::from_secs(86_400);
    for (value, setting) in [
        (V::T1(secs(1)), ax25::wire::Setting::T1(T1::new(Duration::from_secs(1)).unwrap())),
        (V::T1(secs(300)), ax25::wire::Setting::T1(T1::new(minutes).unwrap())),
        (V::T2(secs(300)), ax25::wire::Setting::T2(minutes)),
        (V::T3(secs(86_400)), ax25::wire::Setting::T3(Some(day))),
        (V::Idle(secs(86_400)), ax25::wire::Setting::Idle(Some(day))),
    ] {
        assert_eq!(ax25::wire::Setting::try_from(option(value)), Ok(setting));
    }
    for (value, field, why) in [
        (V::T1(secs(0)), "t1", "0ns is not 1s to 300s"),
        (V::T1(secs(301)), "t1", "301s is not 1s to 300s"),
        (V::T2(secs(301)), "t2", "301s is not 0ns to 300s"),
        (V::T3(secs(86_401)), "t3", "86401s is not 0ns to 86400s"),
        (V::Idle(secs(86_401)), "idle", "86401s is not 0ns to 86400s"),
    ] {
        assert_eq!(refused::<ax25::wire::Setting, _>(option(value)), named(field, why));
    }
}

#[test]
fn netrom_t1_and_the_busy_timer_are_an_hour_at_most_and_idle_a_day() {
    use v1::netrom::option::Value as V;
    let option = |value| v1::netrom::Option { value: Some(value) };
    let hour = Duration::from_secs(3_600);
    let day = Duration::from_secs(86_400);
    for (value, setting) in [
        (V::T1(secs(3_600)), netrom::wire::Setting::T1(hour)),
        (V::Busy(secs(3_600)), netrom::wire::Setting::Busy(hour)),
        (V::Idle(secs(86_400)), netrom::wire::Setting::Idle(Some(day))),
    ] {
        assert_eq!(netrom::wire::Setting::try_from(option(value)), Ok(setting));
    }
    for (value, field, why) in [
        (V::T1(secs(3_601)), "t1", "3601s is not 1s to 3600s"),
        (V::Busy(secs(3_601)), "busy", "3601s is not 1s to 3600s"),
        (V::Idle(secs(86_401)), "idle", "86401s is not 0ns to 86400s"),
    ] {
        assert_eq!(refused::<netrom::wire::Setting, _>(option(value)), named(field, why));
    }
}

#[test]
fn a_rose_timer_is_an_hour_at_most() {
    use v1::rose::option::Value as V;
    let option = |value| v1::rose::Option { value: Some(value) };
    let longest = Duration::from_secs(3_600);
    for (value, setting) in [
        (V::T1(secs(3_600)), rose::wire::Setting::T1(longest)),
        (V::T2(secs(3_600)), rose::wire::Setting::T2(longest)),
        (V::T3(secs(3_600)), rose::wire::Setting::T3(longest)),
        (V::HoldBack(secs(3_600)), rose::wire::Setting::HoldBack(longest)),
    ] {
        assert_eq!(rose::wire::Setting::try_from(option(value)), Ok(setting));
    }
    for (value, field) in [
        (V::T1(secs(3_601)), "t1"),
        (V::T2(secs(3_601)), "t2"),
        (V::T3(secs(3_601)), "t3"),
        (V::HoldBack(secs(3_601)), "hold_back"),
    ] {
        let refusal = refused::<rose::wire::Setting, _>(option(value));
        assert_eq!(refusal, named(field, "3601s is not 1s to 3600s"));
    }
}

#[test]
fn a_rose_idle_timeout_is_a_day_at_most_and_zero_is_none() {
    let idle =
        |seconds| v1::rose::Option { value: Some(v1::rose::option::Value::Idle(secs(seconds))) };
    let longest = Some(Duration::from_secs(86_400));
    assert_eq!(rose::wire::Setting::try_from(idle(86_400)), Ok(rose::wire::Setting::Idle(longest)));
    assert_eq!(rose::wire::Setting::try_from(idle(0)), Ok(rose::wire::Setting::Idle(None)));
    assert_eq!(
        refused::<rose::wire::Setting, _>(idle(86_401)),
        named("idle", "86401s is not 0ns to 86400s")
    );
}

#[test]
fn a_rose_caller_names_the_digipeaters_on_the_side_called_both_ways() {
    let wire = rose_caller_through(&["W7CCC", "W7DDD"]);
    let caller = rose::wire::Caller::try_from(wire.clone()).unwrap();
    assert_eq!(caller.via, rose::wire::Path::new(vec![id("W7AAA")]).unwrap());
    assert_eq!(caller.called_via, rose::wire::Path::new(vec![id("W7CCC"), id("W7DDD")]).unwrap());
    assert_eq!(v1::rose::Caller::from(caller), wire);
}

#[test]
fn a_rose_caller_has_six_digipeaters_at_most_on_the_side_called() {
    let hops = ["A1", "A2", "A3", "A4", "A5", "A6", "A7"];
    assert!(rose::wire::Caller::try_from(rose_caller_through(&hops[..6])).is_ok());
    assert_eq!(
        refused::<rose::wire::Caller, _>(rose_caller_through(&hops)),
        named("called_via", "7 is more than 6")
    );
}

#[test]
fn a_rose_party_without_a_callsign_says_so_both_ways() {
    let wire = v1::rose::Station {
        address: Some(v1::rose::Address { dnic: "2080".to_owned(), number: "175502".to_owned() }),
        ax25: None,
    };
    let party = rose::wire::Party { address: "2080175502".parse::<X121>().unwrap(), ax25: None };
    assert_eq!(rose::wire::Party::try_from(wire.clone()), Ok(party));
    assert_eq!(v1::rose::Station::from(party), wire);
    assert_eq!(refused::<rose::wire::Station, _>(wire), named("ax25", "is absent"));
}

#[test]
fn a_version_is_not_assumed() {
    let effective = v1::ax25::Effective { version: 0, ..Default::default() };
    assert_eq!(ax25::wire::Effective::try_from(effective).unwrap().version, None);
    let asked = option(v1::ax25::option::Value::Version(0));
    assert_eq!(refused::<ax25::wire::Setting, _>(asked), named("version", "is absent"));
    assert_eq!(Version::V2_2.to_string(), "2.2");
}

#[test]
fn a_negative_duration_is_refused() {
    let t1 = option(v1::ax25::option::Value::T1(secs(-1)));
    assert_eq!(refused::<ax25::wire::Setting, _>(t1).0, "t1");
    let bound = v1::ax25::Bound {
        endpoint: Some(v1::ax25::Endpoint { descriptor: Bytes::from_static(b"e") }),
        number: 1,
        backlog: 16,
        answer_time: Some(secs(20)),
    };
    let bound = crate::packet::calls::Bound::<Ax25>::try_from(bound).unwrap();
    assert_eq!(bound.answer_time, Duration::from_secs(20));
}

#[test]
fn a_malformed_request_is_a_status_that_names_the_field() {
    let status = Status::from(Malformed::new("dial.via", "9 is more than 8"));
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(status.message(), "dial.via: 9 is more than 8");
    assert_eq!(status::reason(&status), Some(ErrorReason::Malformed));
    let violations = status.get_details_bad_request().unwrap().field_violations;
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].field, "dial.via");
    assert_eq!(violations[0].description, "9 is more than 8");
}

#[test]
fn each_reason_has_the_status_the_interface_gives_it() {
    let expected = [
        (ErrorReason::Malformed, "MALFORMED", Code::InvalidArgument),
        (ErrorReason::NoSuchPort, "NO_SUCH_PORT", Code::InvalidArgument),
        (ErrorReason::SourceNotBound, "SOURCE_NOT_BOUND", Code::InvalidArgument),
        (ErrorReason::ModeNotOffered, "MODE_NOT_OFFERED", Code::InvalidArgument),
        (ErrorReason::NotLive, "NOT_LIVE", Code::InvalidArgument),
        (ErrorReason::NotAttachedFirst, "NOT_ATTACHED_FIRST", Code::InvalidArgument),
        (ErrorReason::TooLong, "TOO_LONG", Code::InvalidArgument),
        (ErrorReason::NotRegistered, "NOT_REGISTERED", Code::FailedPrecondition),
        (ErrorReason::AlreadyOpen, "ALREADY_OPEN", Code::FailedPrecondition),
        (ErrorReason::StaleInstance, "STALE_INSTANCE", Code::FailedPrecondition),
        (ErrorReason::NotConfigured, "NOT_CONFIGURED", Code::FailedPrecondition),
        (ErrorReason::NeighborInUse, "NEIGHBOR_IN_USE", Code::FailedPrecondition),
        (ErrorReason::AddressNotAvailable, "ADDRESS_NOT_AVAILABLE", Code::FailedPrecondition),
        (ErrorReason::NoDescriptorSocket, "NO_DESCRIPTOR_SOCKET", Code::FailedPrecondition),
        (ErrorReason::UnknownDescriptor, "UNKNOWN_DESCRIPTOR", Code::NotFound),
        (ErrorReason::Ended, "ENDED", Code::NotFound),
        (ErrorReason::NeighborNotFound, "NEIGHBOR_NOT_FOUND", Code::NotFound),
        (ErrorReason::RouteNotFound, "ROUTE_NOT_FOUND", Code::NotFound),
        (ErrorReason::InUse, "IN_USE", Code::AlreadyExists),
        (ErrorReason::AliasInUse, "ALIAS_IN_USE", Code::AlreadyExists),
        (ErrorReason::ProtocolNotOffered, "PROTOCOL_NOT_OFFERED", Code::Unimplemented),
        (ErrorReason::NoRoom, "NO_ROOM", Code::ResourceExhausted),
        (ErrorReason::Stopping, "STOPPING", Code::Unavailable),
        (ErrorReason::ConfigurationChanged, "CONFIGURATION_CHANGED", Code::Aborted),
    ];
    for (reason, name, code) in expected {
        let status = status::refused(reason, "why");
        let info = status.get_details_error_info().unwrap();
        assert_eq!(
            (info.reason.as_str(), info.domain.as_str(), status.code(), status.message()),
            (name, "packet.v1", code, "why")
        );
        assert_eq!(status::reason(&status), Some(reason));
    }
}

#[test]
fn a_refusal_for_length_names_the_field_and_has_the_largest_that_goes_as_data() {
    let malformed = Malformed::new("netrom.info", "159 bytes is more than the 158 of a frame");
    let status = status::too_long(&malformed, 158);
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(status.message(), "netrom.info: 159 bytes is more than the 158 of a frame");
    assert_eq!(status::reason(&status), Some(ErrorReason::TooLong));
    let info = status.get_details_error_info().unwrap();
    let largest = [("largest_packet".to_owned(), "158".to_owned())];
    assert_eq!(info.metadata, std::collections::HashMap::from(largest));
    let violations = status.get_details_bad_request().unwrap().field_violations;
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].field, "netrom.info");
    assert_eq!(status::largest_packet(&status), Some(158));
}

#[test]
fn only_a_refusal_for_length_with_a_number_has_a_largest_packet() {
    let refused = |reason, largest: &str| {
        let metadata = [("largest_packet".to_owned(), largest.to_owned())];
        let details = tonic_types::ErrorDetails::with_error_info(reason, "packet.v1", metadata);
        Status::with_error_details(Code::InvalidArgument, "", details)
    };
    assert_eq!(status::largest_packet(&refused("TOO_LONG", "158")), Some(158));
    assert_eq!(status::largest_packet(&refused("TOO_LONG", "many")), None);
    assert_eq!(status::largest_packet(&refused("MALFORMED", "158")), None);
    assert_eq!(status::largest_packet(&status::refused(ErrorReason::TooLong, "")), None);
}

#[test]
fn a_reason_of_another_domain_is_not_read_as_ours() {
    let details = tonic_types::ErrorDetails::with_error_info(
        "IN_USE",
        "other.v1",
        std::collections::HashMap::new(),
    );
    let status = Status::with_error_details(Code::AlreadyExists, "", details);
    assert_eq!(status::reason(&status), None);
}

#[test]
fn port_down_is_written_as_the_loss_of_the_port_or_the_link_beneath_it() {
    assert_eq!(Local::PortDown.to_string(), "the port or the link beneath it is down");
}

#[test]
fn a_rose_clear_is_written_with_its_cause_and_diagnostic() {
    let cause = rose::wire::Cause { cause: 9, diagnostic: 0 };
    let cleared = rose::wire::Cleared { cause, local: false, failed_at: None };
    assert_eq!(cleared.to_string(), "cleared, cause 9 diagnostic 0");
}

#[test]
fn a_rose_call_cleared_here_as_out_of_order_says_that_the_neighbor_is() {
    let cause = rose::wire::Cause { cause: 9, diagnostic: 0 };
    let cleared = rose::wire::Cleared { cause, local: true, failed_at: None };
    assert_eq!(cleared.to_string(), "cleared, cause 9 diagnostic 0 (the neighbor is out of order)");
}

#[test]
fn a_group_is_three_octets_of_ipv4_or_seven_of_ipv6() {
    use crate::arngll::Group;
    use v1::arngll::group::Family;
    let read = |family| Group::try_from(v1::arngll::Group { family });
    let octets = |most: u8| Bytes::from((1..=most).collect::<Vec<u8>>());
    assert_eq!(read(Some(Family::Ipv4(octets(3)))), Ok(Group::Ipv4([1, 2, 3])));
    assert_eq!(read(Some(Family::Ipv6(octets(7)))), Ok(Group::Ipv6([1, 2, 3, 4, 5, 6, 7])));
    let refused = |family| read(family).unwrap_err().to_string();
    assert_eq!(refused(Some(Family::Ipv4(octets(4)))), "ipv4: 4 octets and not 3");
    assert_eq!(refused(Some(Family::Ipv6(octets(6)))), "ipv6: 6 octets and not 7");
    assert_eq!(read(None), Err(Malformed::absent("family")));
}

#[test]
fn a_nodes_route_is_locked_or_counts_its_obsolescence_from_1() {
    use crate::netrom::routing::{Destination, Obsolescence, Quality, Word};
    use v1::netrom::destination::Learned;
    use v1::netrom::nodes_route::Obsolescence as Wire;

    let wire = |obsolescence| v1::netrom::Destination {
        node: Some(wire_id("N7LEM", 0)),
        aliases: vec![],
        neighbor: Some(wire_id("W1AW", 0)),
        quality: 192,
        port: "vhf".to_owned(),
        learned: Some(Learned::Nodes(v1::netrom::NodesRoute { obsolescence })),
    };
    let route = |obsolescence| Destination {
        station: id("N7LEM"),
        aliases: vec![],
        neighbor: id("W1AW"),
        quality: Quality::new(192).unwrap(),
        word: Word::Netrom { obsolescence },
        port: "vhf".parse::<port::Name>().unwrap(),
    };
    let locked = Some(Wire::Locked(v1::netrom::Locked {}));
    assert_eq!(v1::netrom::Destination::from(route(Obsolescence::Locked)), wire(locked));
    assert_eq!(Destination::try_from(wire(locked)), Ok(route(Obsolescence::Locked)));
    let six = Obsolescence::count(6).unwrap();
    assert_eq!(v1::netrom::Destination::from(route(six)), wire(Some(Wire::Count(6))));
    assert_eq!(Destination::try_from(wire(Some(Wire::Count(6)))), Ok(route(six)));

    let malformed = |obsolescence| refused::<Destination, _>(wire(obsolescence));
    assert_eq!(malformed(None), named("nodes.obsolescence", "is absent"));
    assert_eq!(malformed(Some(Wire::Count(0))), named("nodes.count", "0 is not 1 to 255"));
    assert_eq!(malformed(Some(Wire::Count(256))), named("nodes.count", "256 is not 0 to 255"));
}

#[test]
fn a_moment_that_may_be_absent_is_read_or_is_refused() {
    let wire = |seconds, nanos| Some(prost_types::Timestamp { seconds, nanos });
    let at = jiff::Timestamp::new(45_296, 500).unwrap();
    assert_eq!(optional_moment("read", None), Ok(None));
    assert_eq!(optional_moment("read", wire(45_296, 500)), Ok(Some(at)));
    assert_eq!(
        optional_moment("read", wire(0, 1_000_000_000)).unwrap_err().to_string(),
        "read: parameter 'subsecond nanosecond' is not in the required range of \
         -999999999..=999999999"
    );
}

#[test]
fn a_count_crosses_the_wire_unchanged() {
    assert_eq!(count(0), 0);
    assert_eq!(count(67_108_864), 67_108_864);
    assert_eq!(read_count("total", 67_108_864), Ok(67_108_864));
}

#[test]
fn a_callsign_is_read_in_upper_case_or_is_refused() {
    let kz2x = "KZ2X".parse::<station::Callsign>().unwrap();
    assert_eq!(read_callsign("callsign", "kz2x"), Ok(kz2x));
    assert_eq!(
        read_callsign("callsign", "not a call").unwrap_err().to_string(),
        "callsign: \"not a call\" is not a callsign"
    );
}

fn wire_flexnet_node(highest_ssid: u32, neighbors: &[&str]) -> v1::flexnet::Node {
    let neighbor = |call: &&str| v1::flexnet::Neighbor {
        address: Some(wire_id(call, 0)),
        port: "vhf".into(),
        passive: false,
        relaxed: false,
    };
    v1::flexnet::Node {
        addresses: Some(v1::flexnet::Addresses { lowest: Some(wire_id("KZ2X", 3)), highest_ssid }),
        neighbors: neighbors.iter().map(neighbor).collect(),
    }
}

#[test]
fn a_flexnet_nodes_range_ends_no_lower_than_it_begins_and_its_neighbors_are_named_once() {
    let refused = |node| refused::<crate::flexnet::wire::Node, _>(node);
    assert_eq!(
        refused(wire_flexnet_node(2, &[])),
        named("addresses.highest_ssid", "it is below the lowest")
    );
    assert_eq!(
        refused(wire_flexnet_node(16, &[])),
        named("addresses.highest_ssid", "SSID out of range (0-15): 16")
    );
    assert_eq!(
        refused(wire_flexnet_node(3, &["N7LEM", "W1AW", "N7LEM"])),
        named("neighbors[2].address", "N7LEM is listed twice")
    );
}

#[test]
fn a_flexnet_node_has_no_neighbor_in_its_own_range() {
    let within = |highest: u32, call: &str, ssid: u32| {
        let mut node = wire_flexnet_node(highest, &["N7LEM", call]);
        node.neighbors[1].address = Some(wire_id(call, ssid));
        crate::flexnet::wire::Node::try_from(node).map(|node| node.neighbors.len())
    };
    let own = |ssid: u32| {
        let why = format!("KZ2X-{ssid} is in the node's own range");
        Err(Malformed::new("neighbors[1].address", why))
    };
    assert_eq!(within(9, "KZ2X", 3), own(3));
    assert_eq!(within(9, "KZ2X", 9), own(9));
    assert_eq!(within(9, "KZ2X", 2), Ok(2));
    assert_eq!(within(9, "KZ2X", 10), Ok(2));
    assert_eq!(within(9, "W1AW", 3), Ok(2));
}

#[test]
fn the_flexnet_node_may_have_the_address_of_the_netrom_or_the_rose_node() {
    let stated = |netrom: u32, rose: u32| {
        let identity = v1::Identity {
            netrom: Some(v1::netrom::Node {
                id: Some(wire_id("KZ2X", netrom)),
                ..Default::default()
            }),
            rose: Some(v1::rose::Node {
                ax25: Some(wire_id("KZ2X", rose)),
                addresses: vec![v1::rose::Address {
                    dnic: "3100".to_owned(),
                    number: "123456".to_owned(),
                }],
                ..Default::default()
            }),
            flexnet: Some(wire_flexnet_node(9, &[])),
            ..Default::default()
        };
        crate::station::wire::Identity::try_from(identity).map(|_| ())
    };
    assert_eq!(stated(3, 2), Ok(()));
    assert_eq!(stated(2, 3), Ok(()));
    assert_eq!(stated(3, 3), Ok(()));
    assert_eq!(stated(4, 5), Ok(()));
}

#[test]
fn a_flexnet_destination_has_a_cost() {
    let destination = v1::flexnet::Destination {
        addresses: Some(v1::flexnet::Addresses {
            lowest: Some(wire_id("VK2DOT", 0)),
            highest_ssid: 7,
        }),
        cost: 0,
        neighbor: Some(wire_id("DB0FHN", 0)),
        port: "vhf".into(),
        held_down: false,
    };
    assert_eq!(
        refused::<crate::flexnet::wire::Destination, _>(destination),
        named("cost", "is absent")
    );
}

#[test]
fn each_digipeater_of_a_path_takes_seven_octets_of_the_information_a_port_carries() {
    let through = |digipeaters: usize| Path::new(vec![id("RELAY"); digipeaters]).unwrap();
    assert_eq!(Path::DIRECT.info_left(239), 239);
    assert_eq!(through(1).info_left(239), 232);
    assert_eq!(through(2).info_left(239), 225);
    assert_eq!(through(8).info_left(239), 183);
    assert_eq!(through(8).info_left(57), 1);
    assert_eq!(through(8).info_left(55), 0);
}
