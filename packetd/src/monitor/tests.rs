// SPDX-License-Identifier: ISC

use protocol::arngll::{self as relay, beacon::MacCommand};
use urf::codec::ax25;
use urf::types::arngll::testing::ham;
use urf::types::arngll::{Group, HamAddr};
use urf::types::station::Pattern;
use urf::types::station::testing::id;
use urf::wire::arngll::Destination;
use urf_protocol::ax25::Pid;

use super::*;
use crate::subscribers::Wants;
use urf::wire::monitor::How;

const VHF: port::Num = port::num(1);
const UHF: port::Num = port::num(2);

fn ui(from: &str, to: &str, pid: Pid) -> Bytes {
    ax25::Frame::ui(id(to), id(from), &[], pid, b"hi").encode()
}

fn decode(raw: &Bytes, modulus: Option<Modulus>) -> Decoded {
    decoded(&protocol::classify(raw), modulus, raw)
}

fn received(raw: &Bytes) -> Event {
    let observed = Observed {
        port: crate::port::name("vhf"),
        at: jiff::Timestamp::UNIX_EPOCH,
        how: How::Received(None),
        frame: decode(raw, None),
    };
    Event::Frame(Passed { on: VHF, raw: raw.clone(), observed })
}

fn relayed_data(to: HamAddr, via: Option<(HamAddr, relay::Direction)>) -> Bytes {
    FrameInfo::data(to, ham("N7LEM"), via).with_ack_requested(true).to_vec(b"hello").into()
}

fn filter(ax25: Ax25Filter) -> Filter {
    Filter { ax25: Some(ax25), ..Filter::every_frame() }
}

fn any_ssid(call: &str) -> Pattern {
    Pattern { callsign: *id(call).operator(), ssid: None }
}

#[test]
fn a_numbered_frame_is_read_by_its_links_modulus_and_says_when_that_is_not_known() {
    let raw =
        Bytes::from(b"\xAE\x62\x82\xAE\x40\x40\xE0\x9C\x6E\x98\x8A\x9A\x40\x61\x01\x06".to_vec());
    let seen = |modulus| match decode(&raw, modulus) {
        Decoded::Ax25(seen) => (seen.frame.control, seen.modulus_known),
        other => panic!("not decoded: {other:?}"),
    };
    let (ControlField::S { nr, .. }, true) = seen(Some(Modulus::Mod128)) else {
        panic!("not a supervisory frame of a known modulus");
    };
    assert_eq!(nr.value(), 3);
    let (ControlField::S { nr, .. }, false) = seen(None) else {
        panic!("not a supervisory frame of an unknown modulus");
    };
    assert_eq!(nr.value(), 0);
}

#[test]
fn an_arngll_data_frame_is_decoded_and_what_the_interface_cannot_say_is_its_bytes() {
    let relay = (ham("W1AW"), relay::Direction::Outbound);
    let raw = relayed_data(HamAddr::BROADCAST, Some(relay));
    let frame = arngll::Frame {
        source: Address::parse("N7LEM").unwrap(),
        destination: Destination::AllStations,
        relayed: Some(arngll::Relayed {
            relay: Address::parse("W1AW").unwrap(),
            direction: Some(arngll::Direction::FromRelay),
        }),
        acknowledgment_requested: true,
        payload: Bytes::from_static(b"hello"),
    };
    assert_eq!(decode(&raw, None), Decoded::Arngll(frame));

    let group = Group::Ipv4([0, 0, 251]);
    let Decoded::Arngll(to_group) = decode(&relayed_data(group.into(), None), None) else {
        panic!("a frame to a group");
    };
    assert_eq!(to_group.destination, Destination::Group(group));

    let says = MacCommand::SignalReportRequest.encode();
    let command = FrameInfo::data(ham("KZ2X"), ham("N7LEM"), None).as_type(FrameType::MacCommand);
    let command = Bytes::from(command.to_vec(&says));
    let junk = Bytes::from_static(&[0xFF; 20]);
    for raw in [command, junk] {
        assert_eq!(decode(&raw, None), Decoded::Undecodable(raw.clone()));
    }
}

#[test]
fn a_frame_matches_every_field_given_and_any_alternative_of_each() {
    let frame = received(&ui("N7LEM-5", "APRS", Pid::NoLayer3));
    let given = Ax25Filter {
        sources: vec![id("W1AW").into(), any_ssid("N7LEM")],
        destinations: vec![id("APRS").into()],
        pids: vec![0xCF, 0xF0],
        kinds: vec![Kind::Information, Kind::Ui],
    };
    assert!(filter(Ax25Filter::default()).wants(&frame));
    assert!(filter(given.clone()).wants(&frame));
    let others = [
        Ax25Filter { sources: vec![id("N7LEM-4").into()], ..given.clone() },
        Ax25Filter { destinations: vec![id("APRS-1").into()], ..given.clone() },
        Ax25Filter { pids: vec![0xCF], ..given.clone() },
        Ax25Filter { kinds: vec![Kind::Supervisory, Kind::OtherUnnumbered], ..given },
    ];
    for other in others {
        assert!(!filter(other.clone()).wants(&frame), "{other:?}");
    }
}

#[test]
fn a_filter_for_one_link_layer_shows_only_its_frames_and_none_shows_all() {
    let frames = [
        received(&ui("N7LEM", "APRS", Pid::NoLayer3)),
        received(&relayed_data(ham("KZ2X"), None)),
        received(&Bytes::from_static(&[0xFF; 20])),
    ];
    let shown = |filter: &Filter| frames.each_ref().map(|frame| filter.wants(frame));
    let ax25 = Some(Ax25Filter::default());
    let arngll = Some(ArngllFilter::default());
    let every = Filter::every_frame();
    assert_eq!(shown(&every), [true, true, true]);
    assert_eq!(shown(&Filter { ax25: ax25.clone(), ..every.clone() }), [true, false, false]);
    assert_eq!(shown(&Filter { arngll: arngll.clone(), ..every.clone() }), [false, true, false]);
    assert_eq!(shown(&Filter { ax25, arngll, ..every.clone() }), [true, true, false]);

    let from = |call| vec![Address::parse(call).unwrap()];
    let to = |call| vec![Destination::Station(Address::parse(call).unwrap())];
    let only = |sources, destinations| {
        let arngll = Some(ArngllFilter { sources, destinations });
        shown(&Filter { arngll, ..every.clone() })[1]
    };
    assert!(only(from("N7LEM"), to("KZ2X")));
    assert!(!only(from("KZ2X"), to("KZ2X")));
    assert!(!only(from("N7LEM"), vec![Destination::AllStations]));
}

#[test]
fn a_filter_may_name_a_group() {
    let group = Group::Ipv4([0, 0, 251]);
    let frames = [
        received(&relayed_data(group.into(), None)),
        received(&relayed_data(Group::Ipv4([0, 0, 1]).into(), None)),
        received(&relayed_data(HamAddr::BROADCAST, None)),
    ];
    let destinations = vec![Destination::Group(group)];
    let arngll = Some(ArngllFilter { sources: vec![], destinations });
    let filter = Filter { arngll, ..Filter::every_frame() };
    assert_eq!(frames.each_ref().map(|frame| filter.wants(frame)), [true, false, false]);
}

#[test]
fn ports_and_directions_and_what_is_watched_each_narrow_what_is_shown() {
    let frame = received(&ui("N7LEM", "APRS", Pid::NoLayer3));
    let heard = Heard {
        port: crate::port::name("vhf"),
        at: jiff::Timestamp::UNIX_EPOCH,
        station: Station::Ax25(id("N7LEM")),
        via: vec![],
    };
    let heard = Event::Heard(VHF, heard);
    let every = Filter::every_frame();
    let shown = |filter: Filter| (filter.wants(&frame), filter.wants(&heard));
    assert_eq!(shown(every.clone()), (true, false));
    assert_eq!(shown(Filter { watched: Watched::Heard, ..every.clone() }), (false, true));
    let both = Filter { watched: Watched::Both, ..every };
    assert_eq!(shown(both.clone()), (true, true));
    assert_eq!(shown(Filter { ports: Ports::named([VHF]), ..both.clone() }), (true, true));
    assert_eq!(shown(Filter { ports: Ports::named([UHF]), ..both.clone() }), (false, false));
    let sent = vec![Direction::Transmitted];
    assert_eq!(shown(Filter { directions: sent, ..both.clone() }), (false, true));
    let either = vec![Direction::Transmitted, Direction::Received];
    assert_eq!(shown(Filter { directions: either, ..both }), (true, true));
}

#[test]
fn the_source_of_a_frame_is_heard_and_whoever_repeated_it() {
    let stations = |raw: &[u8]| -> Vec<Station> {
        let frame = protocol::classify(raw).unwrap();
        let heard = stations_heard(&frame, &crate::port::name("vhf"), jiff::Timestamp::UNIX_EPOCH);
        heard.into_iter().map(|heard| heard.station).collect()
    };
    let path = [id("RELAY"), id("WIDE2-1")];
    let frame = ax25::Frame::ui(id("APRS"), id("N7LEM"), &path, Pid::NoLayer3, b"hi");
    let mut repeated = Addressed::parse(&frame.encode()).unwrap();
    assert_eq!(stations(&repeated.encode()), [Station::Ax25(id("N7LEM"))]);
    repeated.digipeat(&[id("RELAY")]);
    let both = [Station::Ax25(id("N7LEM")), Station::Ax25(id("RELAY"))];
    assert_eq!(stations(&repeated.encode()), both);

    let source = Station::Arngll(Address::parse("N7LEM").unwrap());
    let relay = Station::Arngll(Address::parse("W1AW").unwrap());
    let via = |direction| relayed_data(ham("KZ2X"), Some((ham("W1AW"), direction)));
    assert_eq!(stations(&via(relay::Direction::Inbound)), [source]);
    assert_eq!(stations(&via(relay::Direction::Outbound)), [source, relay]);
}
