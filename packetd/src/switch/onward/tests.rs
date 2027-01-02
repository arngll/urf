// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::num::NonZeroU16;
use std::sync::Arc;

use bytes::Bytes;
use crossbeam_channel::Receiver;
use protocol::arngll::beacon::MacCommand;
use protocol::arngll::relay::{Ack, acknowledgment};
use protocol::arngll::{Direction, FrameInfo, FrameType, NetworkId};
use protocol::ax25::n_n::{Alias, Kind};
use protocol::ax25::state::NegotiatedParams;
use protocol::hops::Hop;
use urf::arngll::testing::ham;
use urf::arngll::wire::{Destination, Received};
use urf::arngll::{Address, HamAddr};
use urf::ax25::codec::{Frame, Unnumbered};
use urf::packet::link::{Framing, Mode, Modulation};
use urf::station::testing::id;
use urf_protocol::ax25::{Final, Pid, Poll};

use crate::config::{Digipeat, Medium};
use crate::listener::{self, Arrivals};
use crate::port::{self, Answers, Leaving, Mac};
use crate::switch::{FromLink, Handle, Owner, Taps};

const VHF: port::Num = port::num(1);
const UHF: port::Num = port::num(2);
const HF: port::Num = port::num(3);
const APART: port::Num = port::num(4);

struct Switched {
    handle: Handle,
    leaving: BTreeMap<port::Num, Receiver<Leaving>>,
}

impl Switched {
    fn new() -> Self {
        Self::with_uhf(|uhf| uhf)
    }

    fn with_uhf(uhf: impl FnOnce(Mac) -> Mac) -> Self {
        Self::with(|vhf| vhf, uhf)
    }

    fn with_vhf(vhf: impl FnOnce(Mac) -> Mac) -> Self {
        Self::with(vhf, |uhf| uhf)
    }

    fn with(vhf: impl FnOnce(Mac) -> Mac, uhf: impl FnOnce(Mac) -> Mac) -> Self {
        let mut leaving = BTreeMap::new();
        let mut port = |num, name| {
            let (tx, rx) = crossbeam_channel::unbounded();
            leaving.insert(num, rx);
            Mac::station_for_tests(name, "NJ7P", tx)
        };
        let ports = [
            (VHF, vhf(port(VHF, "vhf")).with_switch("lan")),
            (UHF, uhf(port(UHF, "uhf")).with_switch("lan")),
            (HF, port(HF, "hf").with_switch("lan")),
            (APART, port(APART, "apart")),
        ];
        let ports = ports.map(|(num, mac)| (num, Arc::new(mac)));
        let (handle, _) = Handle::new(Arc::new(BTreeMap::from(ports)), id("NJ7P"));
        Self { handle, leaving }
    }

    fn hears(&self, port: port::Num, raw: &[u8]) {
        self.handle.route_frame(port, raw);
    }

    fn sent(&self) -> Vec<(port::Num, Bytes)> {
        self.leaving
            .iter()
            .flat_map(|(&port, leaving)| leaving.try_iter().map(move |sent| (port, sent.frame)))
            .collect()
    }

    fn sent_after_hearing(&self, port: port::Num, raw: &[u8]) -> Vec<(port::Num, Bytes)> {
        self.hears(port, raw);
        self.sent()
    }

    fn knowing(self, station: &str, port: port::Num) -> Self {
        self.hears(port, &data(ham("NJ7P"), station).to_vec(b"hi"));
        assert_eq!(self.sent(), []);
        self
    }

    fn knowing_ax25(self, station: &str, port: port::Num) -> Self {
        self.hears(port, &ui("NJ7P", station, &[]));
        assert_eq!(self.sent(), []);
        self
    }

    fn listens_on_vhf(&self) -> Arrivals<Received> {
        let bound = self.handle.listeners().bind_arngll(VHF, ham("NJ7P"), Vec::new(), None);
        self.handle.listeners().listen_arngll(bound).expect("nobody listens on it yet")
    }
}

fn data(dst: HamAddr, src: &str) -> FrameInfo {
    FrameInfo::data(dst, ham(src), None)
}

fn ack(from: &str, frame: &[u8]) -> Vec<u8> {
    Ack { acs: acknowledgment(frame), from: ham(from) }.frame().to_vec(&[])
}

fn along(mut frame: Frame, hops: &[(&str, bool)]) -> Vec<u8> {
    let hops: Vec<_> = hops.iter().map(|&(hop, repeated)| (id(hop), repeated)).collect();
    frame.along(&hops);
    frame.encode().to_vec()
}

fn ui(dst: &str, src: &str, hops: &[(&str, bool)]) -> Vec<u8> {
    ui_of(dst, src, hops, b"hello")
}

fn ui_of(dst: &str, src: &str, hops: &[(&str, bool)], info: &[u8]) -> Vec<u8> {
    along(Frame::ui(id(dst), id(src), &[], Pid::NoLayer3, info), hops)
}

fn sabm(dst: &str, src: &str, hops: &[(&str, bool)]) -> Vec<u8> {
    along(Frame::command_u(id(dst), id(src), Unnumbered::Sabm, Poll::Poll), hops)
}

fn on(ports: &[port::Num], raw: &[u8]) -> Vec<(port::Num, Bytes)> {
    ports.iter().map(|&port| (port, Bytes::copy_from_slice(raw))).collect()
}

#[test]
fn a_frame_for_a_station_heard_on_another_port_leaves_by_that_port_unaltered() {
    let station = Switched::new().knowing("KZ2X", UHF);
    let raw = data(ham("KZ2X"), "N7LEM").to_vec(b"hello");
    assert_eq!(station.sent_after_hearing(VHF, &raw), on(&[UHF], &raw));
}

#[test]
fn a_frame_for_a_station_heard_on_the_port_it_arrived_on_goes_nowhere() {
    let station = Switched::new().knowing("KZ2X", VHF);
    let raw = data(ham("KZ2X"), "N7LEM").to_vec(b"hello");
    assert_eq!(station.sent_after_hearing(VHF, &raw), []);
}

#[test]
fn a_frame_for_a_station_not_heard_goes_to_every_other_port_of_the_switch() {
    let station = Switched::new();
    let raw = data(ham("KZ2X"), "N7LEM").to_vec(b"hello");
    assert_eq!(station.sent_after_hearing(VHF, &raw), on(&[UHF, HF], &raw));
}

#[test]
fn a_group_frame_goes_to_every_other_port_and_is_also_taken() {
    let station = Switched::new();
    let heard = station.listens_on_vhf();
    let raw = data(HamAddr::BROADCAST, "N7LEM").to_vec(b"hello");
    assert_eq!(station.sent_after_hearing(VHF, &raw), on(&[UHF, HF], &raw));
    assert_eq!(heard.try_arngll().expect("taken").destination, Destination::AllStations);
}

#[test]
fn a_frame_for_this_station_is_taken_and_not_sent_on() {
    let station = Switched::new();
    let heard = station.listens_on_vhf();
    let raw = data(ham("NJ7P"), "N7LEM").to_vec(b"hello");
    assert_eq!(station.sent_after_hearing(VHF, &raw), []);
    assert!(heard.try_arngll().is_some());
}

#[test]
fn a_frame_this_station_relays_goes_out_where_it_was_heard_and_not_to_another_port() {
    let station = Switched::new();
    let to_relay = Some((ham("NJ7P"), Direction::Inbound));
    let relayed = Some((ham("NJ7P"), Direction::Outbound));
    let raw = FrameInfo::data(ham("KZ2X"), ham("N7LEM"), to_relay).to_vec(b"hello");
    let sent = FrameInfo::data(ham("KZ2X"), ham("N7LEM"), relayed).to_vec(b"hello");
    assert_eq!(station.sent_after_hearing(VHF, &raw), on(&[VHF], &sent));
}

#[test]
fn a_frame_on_its_way_to_another_stations_relay_goes_to_the_port_the_relay_is_at() {
    let station = Switched::new().knowing("K1MAL", UHF).knowing("KZ2X", HF);
    let relay = Some((ham("K1MAL"), Direction::Inbound));
    let raw = FrameInfo::data(ham("KZ2X"), ham("N7LEM"), relay).to_vec(b"hello");
    assert_eq!(station.sent_after_hearing(VHF, &raw), on(&[UHF], &raw));
}

#[test]
fn an_acknowledgment_goes_once_to_the_port_the_frame_it_answers_arrived_on() {
    let station = Switched::new().knowing("KZ2X", UHF);
    let raw = data(ham("KZ2X"), "N7LEM").with_ack_requested(true).to_vec(b"hello");
    let answer = ack("KZ2X", &raw);
    assert_eq!(station.sent_after_hearing(VHF, &raw), on(&[UHF], &raw));
    assert_eq!(station.sent_after_hearing(UHF, &answer), on(&[VHF], &answer));
    assert_eq!(station.sent_after_hearing(UHF, &answer), []);
}

#[test]
fn a_frame_that_is_not_of_the_ports_network_is_not_sent_on_and_teaches_nothing() {
    let station = Switched::new();
    let elsewhere = NetworkId::new(7);
    let foreign = data(HamAddr::BROADCAST, "KZ2X").on_network(elsewhere).to_vec(b"hello");
    assert_eq!(station.sent_after_hearing(UHF, &foreign), []);
    let raw = data(ham("KZ2X"), "N7LEM").to_vec(b"hello");
    assert_eq!(station.sent_after_hearing(VHF, &raw), on(&[UHF, HF], &raw));
}

#[test]
fn a_request_for_a_beacon_crosses_to_a_station_not_yet_heard() {
    let station = Switched::new();
    let request = MacCommand::BeaconRequest { nonce: None }.encode();
    let raw = data(ham("KZ2X"), "N7LEM").as_type(FrameType::MacCommand).to_vec(&request);
    assert_eq!(station.sent_after_hearing(VHF, &raw), on(&[UHF, HF], &raw));
}

#[test]
fn a_frame_longer_than_the_other_port_carries_is_dropped_there() {
    let station = Switched::with_uhf(|uhf| uhf.with_largest_arngll_packet(100));
    let longest = data(ham("KZ2X"), "N7LEM").to_vec(&[b'a'; 100]);
    let too_long = data(ham("KZ2X"), "N7LEM").to_vec(&[b'a'; 101]);
    assert_eq!(station.sent_after_hearing(VHF, &longest), on(&[UHF, HF], &longest));
    assert_eq!(station.sent_after_hearing(VHF, &too_long), on(&[HF], &too_long));
}

#[test]
fn a_frame_too_long_for_802_15_4_is_sent_on_to_a_port_whose_default_mode_has_that_framing() {
    let mode = Mode { modulation: Modulation::Oqpsk, framing: Framing::Ieee802154 };
    let station = Switched::with_uhf(|uhf| uhf.with_medium(Medium::Radio(mode)));
    let longest = data(ham("KZ2X"), "N7LEM").to_vec(&[b'a'; 256]);
    let too_long = data(ham("KZ2X"), "N7LEM").to_vec(&[b'a'; 257]);
    assert_eq!(station.sent_after_hearing(VHF, &longest), on(&[UHF, HF], &longest));
    assert_eq!(station.sent_after_hearing(VHF, &too_long), []);
}

#[test]
fn a_frame_sent_on_goes_in_the_other_ports_default_modulation_and_in_hdlc() {
    let mode = |modulation, framing| Mode { modulation, framing };
    let fx25 = Medium::Radio(mode(Modulation::G3ruh9600, Framing::Fx25));
    let station = Switched::with_uhf(|uhf| uhf.with_medium(fx25)).knowing("KZ2X", UHF);
    station.hears(VHF, &data(ham("KZ2X"), "N7LEM").to_vec(b"hello"));
    let sent = station.leaving[&UHF].try_recv().expect("sent on");
    assert_eq!(sent.mode, Some(mode(Modulation::G3ruh9600, Framing::Hdlc)));
}

#[test]
fn nothing_passes_to_or_from_a_port_that_names_no_switch() {
    let station = Switched::new().knowing("KZ2X", APART);
    let raw = data(ham("KZ2X"), "N7LEM").to_vec(b"hello");
    assert_eq!(station.sent_after_hearing(APART, &raw), []);
    assert_eq!(station.sent_after_hearing(VHF, &raw), on(&[UHF, HF], &raw));
}

#[test]
fn an_ax25_frame_leaves_by_the_port_its_next_station_was_heard_on_unaltered() {
    let station = Switched::new().knowing_ax25("KZ2X", UHF).knowing_ax25("K1MAL", HF);
    for (port, raw) in [
        (UHF, ui("KZ2X", "N7LEM", &[])),
        (UHF, sabm("KZ2X", "N7LEM", &[("W1AW", true)])),
        (HF, sabm("KZ2X", "N7LEM", &[("W1AW", true), ("K1MAL", false)])),
    ] {
        assert_eq!(station.sent_after_hearing(VHF, &raw), on(&[port], &raw));
    }
}

#[test]
fn an_ax25_frame_for_a_station_heard_on_the_port_it_arrived_on_goes_nowhere() {
    let station = Switched::new().knowing_ax25("KZ2X", VHF);
    assert_eq!(station.sent_after_hearing(VHF, &sabm("KZ2X", "N7LEM", &[])), []);
}

#[test]
fn an_ax25_frame_for_a_station_not_heard_goes_to_every_other_port_of_the_switch() {
    let station = Switched::new();
    let raw = sabm("KZ2X", "N7LEM", &[]);
    assert_eq!(station.sent_after_hearing(VHF, &raw), on(&[UHF, HF], &raw));
}

#[test]
fn a_nodes_broadcast_goes_to_every_other_port_and_is_also_taken() {
    let (tap, tapped) = crossbeam_channel::bounded(1);
    let Switched { handle, leaving } = Switched::new();
    let handle = handle.with_taps(Taps([(Owner::Netrom, tap.into())].into()));
    let station = Switched { handle, leaving };
    let raw = Frame::ui(id("NODES"), id("KZ2X"), &[], Pid::NetRom, b"nodes").encode();
    assert_eq!(station.sent_after_hearing(VHF, &raw), on(&[UHF, HF], &raw));
    assert!(matches!(tapped.try_recv(), Ok(FromLink::Broadcast { .. })));
}

#[test]
fn a_call_to_this_station_is_answered_where_it_was_heard_and_not_sent_on() {
    let station = Switched::new();
    let raw = sabm("NJ7P-7", "N7LEM", &[]);
    let every = listener::Ports::Every;
    let address = listener::Address::Station(id("NJ7P-7"));
    let _calls = station.handle.listeners().open(listener::Kind::Ax25, address, every);
    assert_eq!(station.sent_after_hearing(VHF, &raw), []);

    let dm = Frame::response_u(id("N7LEM"), id("NJ7P"), Unnumbered::Dm, Final::Final).encode();
    let unserved = sabm("NJ7P", "N7LEM", &[]);
    assert_eq!(station.sent_after_hearing(VHF, &unserved), on(&[VHF], &dm));
}

#[test]
fn a_frame_a_digipeater_repeated_teaches_the_digipeaters_port_and_not_the_sources() {
    let station = Switched::new().knowing_ax25("N7LEM", VHF);
    station.hears(UHF, &ui("NJ7P", "N7LEM", &[("K1MAL", true)]));
    assert_eq!(station.sent(), []);
    let to_the_source = ui("N7LEM", "KZ2X", &[]);
    assert_eq!(station.sent_after_hearing(HF, &to_the_source), on(&[VHF], &to_the_source));
    let to_the_digipeater = ui("N7LEM", "KZ2X", &[("K1MAL", false)]);
    assert_eq!(station.sent_after_hearing(HF, &to_the_digipeater), on(&[UHF], &to_the_digipeater));
}

#[test]
fn a_digipeated_frame_leaves_by_the_port_its_next_station_was_heard_on_or_by_every_port() {
    let station = Switched::new().knowing_ax25("KZ2X", UHF).knowing_ax25("K1MAL", VHF);
    for (ports, dst) in [(&[UHF][..], "KZ2X"), (&[VHF], "K1MAL"), (&[VHF, UHF, HF], "W1AW")] {
        let raw = sabm(dst, "N7LEM", &[("NJ7P", false)]);
        let repeated = sabm(dst, "N7LEM", &[("NJ7P", true)]);
        assert_eq!(station.sent_after_hearing(VHF, &raw), on(ports, &repeated), "{dst}");
    }
}

#[test]
fn a_frame_through_this_station_that_the_port_does_not_repeat_goes_nowhere() {
    let station = Switched::with_vhf(|vhf| vhf.with_digipeating(Digipeat::Off));
    assert_eq!(station.sent_after_hearing(VHF, &ui("KZ2X", "N7LEM", &[("NJ7P", false)])), []);
}

#[test]
fn a_frame_passed_by_an_n_n_alias_leaves_as_a_digipeated_one_and_its_copy_goes_nowhere() {
    let wide = || vec![Alias::new("WIDE", 2, Kind::Trace).unwrap()];
    let station = Switched::with_vhf(|vhf| vhf.with_n_n(wide())).knowing_ax25("K1MAL", UHF);
    let raw = ui("APRS", "N7LEM", &[("WIDE1-1", false), ("K1MAL", false)]);
    let passed = ui("APRS", "N7LEM", &[("NJ7P", true), ("WIDE1", true), ("K1MAL", false)]);
    assert_eq!(station.sent_after_hearing(VHF, &raw), on(&[UHF], &passed));
    let copy = ui("APRS", "N7LEM", &[("W1AW", true), ("WIDE1-1", false)]);
    assert_eq!(station.sent_after_hearing(VHF, &copy), []);
}

#[test]
fn a_frame_for_an_address_held_only_on_another_port_is_sent_on_and_not_answered() {
    let station = Switched::with_uhf(|uhf| {
        uhf.answer(Answers { address: Some(id("VK3XX")), ..Answers::default() });
        uhf
    });
    for raw in [sabm("VK3XX", "N7LEM", &[]), ui("KZ2X", "N7LEM", &[("VK3XX", false)])] {
        assert_eq!(station.sent_after_hearing(VHF, &raw), on(&[UHF, HF], &raw));
    }
}

#[test]
fn a_frame_for_an_address_a_client_has_bound_on_the_port_is_not_sent_on() {
    let station = Switched::new();
    let only = |port| listener::Ports::Only([port].into());
    let bound = listener::Address::Station(id("VK3XX"));
    let _calls = station.handle.listeners().open(listener::Kind::Ax25, bound, only(VHF));
    let raw = ui("VK3XX", "N7LEM", &[]);
    assert_eq!(station.sent_after_hearing(VHF, &raw), []);
    assert_eq!(station.sent_after_hearing(UHF, &raw), on(&[VHF, HF], &raw));
}

#[test]
fn an_ax25_frame_longer_than_the_other_port_carries_is_dropped_there() {
    let at_most = |octets| NegotiatedParams::v2_0_defaults().with_max_info_len(octets);
    let station = Switched::with_uhf(|uhf| uhf.with_params(at_most(NonZeroU16::new(100).unwrap())));
    let via = [("W1AW", true)];
    let longest = ui_of("KZ2X", "N7LEM", &via, &[b'a'; 100]);
    let too_long = ui_of("KZ2X", "N7LEM", &via, &[b'a'; 101]);
    assert_eq!(station.sent_after_hearing(VHF, &longest), on(&[UHF, HF], &longest));
    assert_eq!(station.sent_after_hearing(VHF, &too_long), on(&[HF], &too_long));
}

#[test]
fn an_i_frame_of_a_modulo_128_link_may_be_as_long_as_the_other_port_carries() {
    let at_most = |octets| NegotiatedParams::v2_0_defaults().with_max_info_len(octets);
    let station = Switched::with_uhf(|uhf| uhf.with_params(at_most(NonZeroU16::new(100).unwrap())));
    let i_frame = |octets| {
        let mut raw = ui_of("KZ2X", "N7LEM", &[], &vec![b'a'; octets]);
        raw.splice(14..15, [0, 0]);
        raw
    };
    let longest = i_frame(100);
    assert_eq!(station.sent_after_hearing(VHF, &longest), on(&[UHF, HF], &longest));
    let too_long = i_frame(101);
    assert_eq!(station.sent_after_hearing(VHF, &too_long), on(&[HF], &too_long));
}

#[test]
fn no_ax25_frame_passes_to_or_from_a_port_that_names_no_switch() {
    let station = Switched::new();
    let raw = ui("KZ2X", "N7LEM", &[]);
    assert_eq!(station.sent_after_hearing(APART, &raw), []);
    let repeated = ui("KZ2X", "N7LEM", &[("NJ7P", true)]);
    let through = ui("KZ2X", "N7LEM", &[("NJ7P", false)]);
    assert_eq!(station.sent_after_hearing(APART, &through), on(&[APART], &repeated));
}

#[test]
fn a_port_alone_repeats_a_frame_through_it_on_itself_whether_or_not_its_next_station_was_heard() {
    let through = ui("KZ2X", "N7LEM", &[("NJ7P", false)]);
    let repeated = ui("KZ2X", "N7LEM", &[("NJ7P", true)]);
    let never_heard = Switched::new();
    assert_eq!(never_heard.sent_after_hearing(APART, &through), on(&[APART], &repeated));
    let heard = Switched::new().knowing_ax25("KZ2X", APART);
    assert_eq!(heard.sent_after_hearing(APART, &through), on(&[APART], &repeated));
    let heard_elsewhere = Switched::new().knowing_ax25("KZ2X", VHF);
    assert_eq!(heard_elsewhere.sent_after_hearing(APART, &through), on(&[APART], &repeated));
}

#[test]
fn a_port_alone_sends_nothing_on_and_answers_nothing_for_a_frame_that_is_not_through_it() {
    let station = Switched::new().knowing_ax25("KZ2X", VHF).knowing("KZ2X", UHF);
    for raw in [
        ui("KZ2X", "N7LEM", &[]),
        sabm("KZ2X", "N7LEM", &[]),
        sabm("KZ2X", "N7LEM", &[("W1AW", false)]),
        sabm("KZ2X", "N7LEM", &[("W1AW", false), ("NJ7P", false)]),
        data(ham("KZ2X"), "N7LEM").to_vec(b"hello"),
        data(HamAddr::BROADCAST, "N7LEM").to_vec(b"hello"),
    ] {
        assert_eq!(station.sent_after_hearing(APART, &raw), []);
    }
}

#[test]
fn a_port_alone_relays_an_arngll_frame_on_itself() {
    let station = Switched::new();
    let to_relay = Some((ham("NJ7P"), Direction::Inbound));
    let relayed = Some((ham("NJ7P"), Direction::Outbound));
    let raw = FrameInfo::data(ham("KZ2X"), ham("N7LEM"), to_relay).to_vec(b"hello");
    let sent = FrameInfo::data(ham("KZ2X"), ham("N7LEM"), relayed).to_vec(b"hello");
    assert_eq!(station.sent_after_hearing(APART, &raw), on(&[APART], &sent));
}

#[test]
fn a_call_for_an_address_that_only_a_port_of_another_switch_holds_is_not_answered() {
    let station = Switched::with_vhf(|vhf| {
        vhf.answer(Answers { address: Some(id("VK3XX")), ..Answers::default() });
        vhf
    });
    let only_vhf = listener::Ports::Only([VHF].into());
    let bound = listener::Address::Station(id("NJ7P-7"));
    let _calls = station.handle.listeners().open(listener::Kind::Ax25, bound, only_vhf);
    for held_on_vhf in ["VK3XX", "NJ7P-7"] {
        let call = sabm(held_on_vhf, "N7LEM", &[]);
        assert_eq!(station.sent_after_hearing(APART, &call), [], "{held_on_vhf}");
    }
}

fn with_kz2x_bound_to_uhf() -> Switched {
    let address = Address::parse("KZ2X").unwrap();
    Switched::with_uhf(|uhf| uhf.with_bound(&[Hop::Ax25(id("KZ2X")), Hop::Arngll(address)]))
}

#[test]
fn a_frame_for_a_station_bound_to_a_port_leaves_by_that_port_though_it_was_never_heard() {
    let station = with_kz2x_bound_to_uhf();
    for raw in [
        ui("KZ2X", "N7LEM", &[]),
        sabm("W1AW", "N7LEM", &[("KZ2X", false)]),
        data(ham("KZ2X"), "N7LEM").to_vec(b"hello"),
    ] {
        assert_eq!(station.sent_after_hearing(VHF, &raw), on(&[UHF], &raw));
    }
    let through = ui("KZ2X", "N7LEM", &[("NJ7P", false)]);
    let repeated = ui("KZ2X", "N7LEM", &[("NJ7P", true)]);
    assert_eq!(station.sent_after_hearing(VHF, &through), on(&[UHF], &repeated));
}

#[test]
fn a_bound_station_heard_on_another_port_stays_at_the_port_it_is_bound_to() {
    let station = with_kz2x_bound_to_uhf().knowing_ax25("KZ2X", HF).knowing("KZ2X", HF);
    for raw in [ui("KZ2X", "N7LEM", &[]), data(ham("KZ2X"), "N7LEM").to_vec(b"hello")] {
        assert_eq!(station.sent_after_hearing(VHF, &raw), on(&[UHF], &raw));
    }
}
