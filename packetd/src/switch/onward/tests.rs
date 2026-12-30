// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::num::NonZeroU16;
use std::sync::Arc;

use bytes::Bytes;
use crossbeam_channel::Receiver;
use protocol::arngll::beacon::MacCommand;
use protocol::arngll::relay::{Ack, acknowledgment};
use protocol::arngll::{Direction, FrameInfo, FrameType, NetworkId};
use protocol::ax25::state::NegotiatedParams;
use urf::arngll::HamAddr;
use urf::arngll::testing::ham;
use urf::arngll::wire::{Destination, Received};
use urf::packet::link::{Framing, Mode, Modulation};
use urf::station::testing::id;

use crate::config::Medium;
use crate::listener::Arrivals;
use crate::port::{self, Leaving, Mac};
use crate::switch::Handle;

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
        let mut leaving = BTreeMap::new();
        let mut port = |num, name| {
            let (tx, rx) = crossbeam_channel::unbounded();
            leaving.insert(num, rx);
            Mac::station_for_tests(name, "NJ7P", tx)
        };
        let ports = [
            (VHF, port(VHF, "vhf").with_switch("lan")),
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
    let at_most = |octets| NegotiatedParams::v2_0_defaults().with_max_info_len(octets);
    let station =
        Switched::with_uhf(|uhf| uhf.with_params(at_most(NonZeroU16::new(100).unwrap())));
    let longest = data(ham("KZ2X"), "N7LEM").to_vec(&[b'a'; 100]);
    let too_long = data(ham("KZ2X"), "N7LEM").to_vec(&[b'a'; 101]);
    assert_eq!(station.sent_after_hearing(VHF, &longest), on(&[UHF, HF], &longest));
    assert_eq!(station.sent_after_hearing(VHF, &too_long), on(&[HF], &too_long));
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
