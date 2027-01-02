// SPDX-License-Identifier: ISC

use urf::ax25::wire::Path;
use urf::station::wire::NeighborOptions;
use urf_protocol::ax25::{Final, Modulus, Seq, SupervisoryKind};

use super::stations::{Hops, Station, along, read, told};
use super::*;
use crate::identity::Neighbor;
use crate::listener::{Address, Kind, Listing, Ports, Takes};

const FROM_CALLER: Hops = &[("KZ2X-3", false)];
const TO_CALLER: Hops = &[("KZ2X-3", true)];
const TO_CALLED: Hops = &[("KZ2X-3", true), ("DB0FHN", false)];
const FROM_CALLED: Hops = &[("DB0FHN", true), ("KZ2X-3", false)];

fn command(kind: Unnumbered, hops: Hops) -> Frame {
    along(Frame::command_u(id("HB9AJ-4"), id("W1AW"), kind, Poll::Poll), hops)
}

fn answer(kind: Unnumbered, hops: Hops) -> Frame {
    along(Frame::response_u(id("W1AW"), id("HB9AJ-4"), kind, Final::Final), hops)
}

fn seq(n: u8) -> Seq {
    Seq::new(n, Modulus::Mod8).expect("a number at modulo 8")
}

fn data(from: &str, to: &str, pid: Pid, info: &'static [u8], hops: Hops) -> Frame {
    let info = Bytes::from_static(info);
    along(Frame::command_i(id(to), id(from), seq(0), seq(0), Poll::NoPoll, pid, info), hops)
}

fn ui(from: &str, to: &str, info: &[u8], hops: Hops) -> Frame {
    let frame = Frame::command_u(id(to), id(from), Unnumbered::Ui(Pid::NoLayer3), Poll::Poll);
    along(frame.with_info(Bytes::copy_from_slice(info)), hops)
}

struct Passer {
    station: Station,
    start: Instant,
    ticks: u32,
}

impl Passer {
    fn new() -> Self {
        let start = Instant::now();
        let at = [at("DB0FHN", UHF), at("N7LEM", VHF)];
        let node = FlexnetNode {
            addresses: Addresses { callsign: who("KZ2X"), ssids: ssids(Ssid::S3, Ssid::S9) },
            neighbors: at
                .map(|at| FlexnetNeighbor { at, role: Role::Passive, rules: Rules::Strict })
                .to_vec(),
        };
        let mut station = Station::new(node, start);
        let table = &mut station.flexnet.table;
        for neighbor in at {
            table.hello(neighbor.id, ssids(Ssid::S0, Ssid::S7));
            table.link_cost(neighbor.id, NonZeroU32::new(5).expect("a cost"));
        }
        station.flexnet.tell_ports_neighbors();
        let mut passer = Self { station, start, ticks: 0 };
        passer.announces("DB0FHN", b"3HB9AJ 0?123 \r");
        passer
    }

    fn announces(&mut self, neighbor: &str, routes: &[u8]) {
        let Ok(Message::Routes(routes)) = Message::parse(routes) else {
            panic!("a message of routes");
        };
        self.station.flexnet.table.announced(id(neighbor), routes.entries());
    }

    fn hears(&mut self, port: port::Num, frame: &Frame) {
        self.station.switch.route_frame(port, &frame.encode());
        self.runs(2);
    }

    fn runs(&mut self, ticks: u32) {
        for _ in 0..ticks {
            self.ticks += 1;
            self.station.step(self.start + TICK * self.ticks);
        }
    }

    fn sends(&self, port: port::Num) -> Vec<Frame> {
        read(&self.station.sent(port))
    }

    fn joined() -> Self {
        let mut node = Self::new();
        node.hears(VHF, &command(Unnumbered::Sabm, FROM_CALLER));
        node.hears(UHF, &answer(Unnumbered::Ua, FROM_CALLED));
        assert_eq!(node.sends(VHF), [answer(Unnumbered::Ua, TO_CALLER)]);
        assert_eq!(node.sends(UHF), [command(Unnumbered::Sabm, TO_CALLED)]);
        node
    }

    fn is_configured_with(&mut self, neighbor: Via<port::Num>, via: &[&str]) {
        let via = Path::new(via.iter().map(|hop| id(hop)).collect()).expect("a path");
        let known = port::Neighbor {
            via: via.clone(),
            mode: None,
            max_calls: None,
            options: NeighborOptions::default(),
        };
        let mac = self.station.switch.mac(neighbor.port).expect("the port");
        mac.neighbors_are(BTreeMap::from([(neighbor.id, known)]));
        self.station.handle.neighbors_are(vec![Neighbor {
            at: neighbor,
            via,
            mode: None,
            netrom: None,
            max_calls: None,
            options: NeighborOptions::default(),
        }]);
        self.runs(1);
    }
}

#[test]
fn a_call_through_the_node_goes_on_through_the_neighbor_the_table_names() {
    let mut node = Passer::new();
    node.hears(VHF, &command(Unnumbered::Sabm, FROM_CALLER));
    assert_eq!(node.sends(UHF), [command(Unnumbered::Sabm, TO_CALLED)]);
    assert_eq!(node.sends(VHF), [], "the caller is not answered before the far side is");

    node.hears(VHF, &command(Unnumbered::Sabm, FROM_CALLER));
    assert_eq!(node.sends(UHF), [], "a call that is repeated is not placed twice");

    node.hears(UHF, &answer(Unnumbered::Ua, FROM_CALLED));
    assert_eq!(node.sends(VHF), [answer(Unnumbered::Ua, TO_CALLER)]);
}

#[test]
fn a_sabme_goes_on_as_a_sabme() {
    let mut node = Passer::new();
    node.hears(VHF, &command(Unnumbered::Sabme, FROM_CALLER));
    assert_eq!(node.sends(UHF), [command(Unnumbered::Sabme, TO_CALLED)]);
}

#[test]
fn a_next_digipeater_that_is_the_neighbor_itself_is_not_put_into_the_path_again() {
    let mut node = Passer::new();
    let through_both = [("KZ2X-3", false), ("DB0FHN", false)];
    node.hears(VHF, &command(Unnumbered::Sabm, &through_both));
    assert_eq!(node.sends(UHF), [command(Unnumbered::Sabm, TO_CALLED)]);
}

#[test]
fn a_hop_that_was_sent_the_frame_by_a_station_in_the_table_is_dropped_from_the_path() {
    let mut node = Passer::new();
    let heard = [("DB0ABC", true), ("N7LEM", true), ("RELAY", true), ("KZ2X-3", false)];
    node.hears(VHF, &command(Unnumbered::Sabm, &heard));
    let sent = [("DB0ABC", true), ("N7LEM", true), ("KZ2X-3", true), ("DB0FHN", false)];
    assert_eq!(node.sends(UHF), [command(Unnumbered::Sabm, &sent)]);
}

#[test]
fn a_neighbor_whose_link_is_down_is_known_and_is_called_on_its_port() {
    let mut node = Passer::new();
    node.station.flexnet.table.forget(id("N7LEM"));
    node.station.flexnet.tell_ports_neighbors();
    let heard = [("N7LEM", true), ("RELAY", true), ("KZ2X-3", false)];
    node.hears(VHF, &command(Unnumbered::Sabm, &heard));
    let sent = [("N7LEM", true), ("KZ2X-3", true), ("DB0FHN", false)];
    assert_eq!(node.sends(UHF), [command(Unnumbered::Sabm, &sent)]);

    let to_n7lem =
        |hops| along(Frame::command_u(id("N7LEM"), id("W1AW"), Unnumbered::Sabm, Poll::Poll), hops);
    node.hears(UHF, &to_n7lem(FROM_CALLER));
    assert_eq!(node.sends(VHF), [to_n7lem(TO_CALLER)]);
}

#[test]
fn a_hop_in_the_range_of_a_neighbor_whose_cost_is_not_measured_yet_is_the_neighbor() {
    let mut node = Passer::new();
    let table = &mut node.station.flexnet.table;
    table.forget(id("N7LEM"));
    table.hello(id("N7LEM"), ssids(Ssid::S0, Ssid::S7));
    node.station.flexnet.tell_ports_neighbors();
    let heard = [("N7LEM-4", true), ("RELAY", true), ("KZ2X-3", false)];
    node.hears(VHF, &command(Unnumbered::Sabm, &heard));
    let sent = [("N7LEM-4", true), ("KZ2X-3", true), ("DB0FHN", false)];
    assert_eq!(node.sends(UHF), [command(Unnumbered::Sabm, &sent)]);
}

#[test]
fn a_station_that_was_only_heard_is_not_known_and_a_configured_one_is() {
    let relayed = [("RELAY", true), ("KZ2X-3", false)];
    let mut node = Passer::new();
    node.hears(VHF, &Frame::ui(id("BEACON"), id("W1AW"), &[], Pid::NoLayer3, b"here"));
    node.hears(VHF, &command(Unnumbered::Sabm, &relayed));
    let sent = [("RELAY", true), ("KZ2X-3", true), ("DB0FHN", false)];
    assert_eq!(node.sends(UHF), [command(Unnumbered::Sabm, &sent)]);

    let mut node = Passer::new();
    node.is_configured_with(at("W1AW", VHF), &[]);
    node.hears(VHF, &command(Unnumbered::Sabm, &relayed));
    assert_eq!(node.sends(UHF), [command(Unnumbered::Sabm, TO_CALLED)]);
}

#[test]
fn a_call_that_would_go_back_to_the_neighbor_it_came_from_is_dropped() {
    let mut node = Passer::new();
    node.hears(UHF, &command(Unnumbered::Sabm, &[("DB0FHN", true), ("KZ2X-3", false)]));
    let from_db0fhn = Frame::command_u(id("HB9AJ-4"), id("DB0FHN"), Unnumbered::Sabm, Poll::Poll);
    node.hears(UHF, &along(from_db0fhn, FROM_CALLER));
    node.runs(100);
    assert_eq!((node.sends(VHF), node.sends(UHF)), (vec![], vec![]));
}

#[test]
fn a_call_that_came_from_an_address_in_a_neighbors_range_does_not_go_back_to_the_neighbor() {
    let mut node = Passer::new();
    let heard = [("DB0FHN-5", true), ("KZ2X-3", false)];
    node.hears(UHF, &command(Unnumbered::Sabm, &heard));
    node.runs(100);
    assert_eq!((node.sends(VHF), node.sends(UHF)), (vec![], vec![]));

    node.hears(UHF, &ui("W1AW", "HB9AJ-4", b"hello", &heard));
    let sent = [("DB0FHN-5", true), ("KZ2X-3", true), ("DB0FHN", false)];
    assert_eq!(node.sends(UHF), [ui("W1AW", "HB9AJ-4", b"hello", &sent)]);
}

#[test]
fn a_call_from_an_address_outside_a_neighbors_range_goes_on_to_the_neighbor() {
    let mut node = Passer::new();
    node.hears(UHF, &command(Unnumbered::Sabm, &[("DB0FHN-8", true), ("KZ2X-3", false)]));
    let sent = [("DB0FHN-8", true), ("KZ2X-3", true), ("DB0FHN", false)];
    assert_eq!(node.sends(UHF), [command(Unnumbered::Sabm, &sent)]);
}

#[test]
fn a_call_goes_to_the_neighbor_it_came_from_on_another_port() {
    let mut node = Passer::new();
    node.hears(VHF, &command(Unnumbered::Sabm, &[("DB0FHN", true), ("KZ2X-3", false)]));
    let sent = [("DB0FHN", true), ("KZ2X-3", true), ("DB0FHN", false)];
    assert_eq!(node.sends(UHF), [command(Unnumbered::Sabm, &sent)]);
}

#[test]
fn a_call_goes_back_through_a_digipeater_that_is_no_neighbor() {
    let mut node = Passer::new();
    node.is_configured_with(at("DB0FHN", UHF), &["RELAY"]);
    let heard = [("DB0FHN", true), ("RELAY", true), ("KZ2X-3", false)];
    node.hears(UHF, &command(Unnumbered::Sabm, &heard));
    let sent = [("DB0FHN", true), ("KZ2X-3", true), ("RELAY", false), ("DB0FHN", false)];
    assert_eq!(node.sends(UHF), [command(Unnumbered::Sabm, &sent)]);
}

#[test]
fn a_ui_frame_goes_back_to_the_neighbor_it_came_from() {
    let mut node = Passer::new();
    let heard = [("DB0FHN", true), ("KZ2X-3", false)];
    node.hears(UHF, &ui("W1AW", "HB9AJ-4", b"hello", &heard));
    let sent = [("DB0FHN", true), ("KZ2X-3", true), ("DB0FHN", false)];
    assert_eq!(node.sends(UHF), [ui("W1AW", "HB9AJ-4", b"hello", &sent)]);
}

#[test]
fn a_call_whose_path_would_hold_more_than_eight_digipeaters_is_dropped() {
    let mut node = Passer::new();
    let ahead = ["DB0AAA", "DB0BBB", "DB0CCC", "DB0DDD", "DB0EEE", "DB0FFF", "DB0GGG"];
    let mut hops = vec![("KZ2X-3", false)];
    hops.extend(ahead.map(|hop| (hop, false)));
    node.announces("DB0FHN", b"3DB0AAA00123 \r");
    node.hears(VHF, &command(Unnumbered::Sabm, &hops));
    node.runs(100);
    assert_eq!((node.sends(VHF), node.sends(UHF)), (vec![], vec![]));
}

#[test]
fn a_call_the_far_side_refuses_is_answered_with_dm() {
    let mut node = Passer::new();
    node.hears(VHF, &command(Unnumbered::Sabm, FROM_CALLER));
    node.hears(UHF, &answer(Unnumbered::Dm, FROM_CALLED));
    assert_eq!(node.sends(VHF), [answer(Unnumbered::Dm, TO_CALLER)]);
}

#[test]
fn a_call_the_far_side_does_not_answer_in_4_seconds_is_not_answered_and_may_be_placed_again() {
    let mut node = Passer::new();
    node.hears(VHF, &command(Unnumbered::Sabm, FROM_CALLER));
    node.runs(36);
    node.hears(VHF, &command(Unnumbered::Sabm, FROM_CALLER));
    assert_eq!(node.sends(UHF), [command(Unnumbered::Sabm, TO_CALLED)]);
    node.runs(5);
    node.hears(VHF, &command(Unnumbered::Sabm, FROM_CALLER));
    assert_eq!(node.sends(UHF), [command(Unnumbered::Sabm, TO_CALLED)]);
    assert_eq!(node.sends(VHF), []);
}

#[test]
fn what_arrives_on_one_link_is_sent_on_the_other_under_its_pid() {
    let mut node = Passer::joined();
    node.hears(VHF, &data("W1AW", "HB9AJ-4", Pid::NetRom, b"nodes", FROM_CALLER));
    let sent = node.sends(UHF);
    assert_eq!(told(&sent), [(Pid::NetRom, Bytes::from_static(b"nodes"))]);
    assert_eq!(
        sent[0].path().hops().collect::<Vec<_>>(),
        [(id("KZ2X-3"), true), (id("DB0FHN"), false)]
    );

    node.hears(UHF, &data("HB9AJ-4", "W1AW", Pid::NoLayer3, b"hello", FROM_CALLED));
    node.runs(1);
    assert_eq!(told(&node.sends(VHF)), [(Pid::NoLayer3, Bytes::from_static(b"hello"))]);
}

#[test]
fn a_link_that_ends_ends_the_other() {
    let mut node = Passer::joined();
    node.hears(VHF, &command(Unnumbered::Disc, FROM_CALLER));
    assert_eq!(node.sends(VHF), [answer(Unnumbered::Ua, TO_CALLER)]);
    assert_eq!(node.sends(UHF), [command(Unnumbered::Disc, TO_CALLED)]);

    let mut node = Passer::joined();
    let far_disc = Frame::command_u(id("W1AW"), id("HB9AJ-4"), Unnumbered::Disc, Poll::Poll);
    node.hears(UHF, &along(far_disc.clone(), FROM_CALLED));
    assert_eq!(node.sends(VHF), [along(far_disc, TO_CALLER)]);
}

#[test]
fn a_link_that_fails_is_named_to_the_other_side_before_it_is_disconnected() {
    let mut node = Passer::joined();
    node.hears(VHF, &data("W1AW", "HB9AJ-4", Pid::NoLayer3, b"hi", FROM_CALLER));
    let _acknowledged = node.sends(VHF);
    let mut heard = Vec::new();
    for _ in 0..1000 {
        node.runs(1);
        heard.extend(node.sends(VHF));
        if !told(&heard).is_empty() {
            break;
        }
    }
    let failed = Bytes::from_static(b"Link failure with HB9AJ-4\r");
    assert_eq!(told(&heard), [(Pid::NoLayer3, failed)]);

    let (to, from) = (id("HB9AJ-4"), id("W1AW"));
    let taken = Frame::response_s(to, from, SupervisoryKind::Rr, seq(1), Final::NotFinal);
    node.hears(VHF, &along(taken, FROM_CALLER));
    let disc = Frame::command_u(id("W1AW"), id("HB9AJ-4"), Unnumbered::Disc, Poll::Poll);
    assert_eq!(node.sends(VHF), [along(disc, TO_CALLER)]);
}

#[test]
fn a_caller_that_hangs_up_unanswered_is_told_dm_and_the_far_link_is_ended_if_it_comes_up() {
    let mut node = Passer::new();
    node.hears(VHF, &command(Unnumbered::Sabm, FROM_CALLER));
    node.hears(VHF, &command(Unnumbered::Disc, FROM_CALLER));
    assert_eq!(node.sends(VHF), [answer(Unnumbered::Dm, TO_CALLER)]);
    let _sabm = node.sends(UHF);
    node.hears(UHF, &answer(Unnumbered::Ua, FROM_CALLED));
    assert_eq!(node.sends(UHF), [command(Unnumbered::Disc, TO_CALLED)]);
    assert_eq!(node.sends(VHF), []);
}

#[test]
fn a_configured_neighbor_comes_before_the_table_and_is_reached_by_its_path() {
    let mut node = Passer::new();
    node.is_configured_with(at("HB9AJ-4", VHF), &["RELAY"]);
    node.hears(VHF, &command(Unnumbered::Sabm, FROM_CALLER));
    let sent = [("KZ2X-3", true), ("RELAY", false)];
    assert_eq!(node.sends(VHF), [command(Unnumbered::Sabm, &sent)]);
    assert_eq!(node.sends(UHF), []);
}

#[test]
fn a_station_in_no_table_is_called_on_the_port_it_was_last_heard_on() {
    let beacon = Frame::ui(id("BEACON"), id("VK2DOT"), &[], Pid::NoLayer3, b"here");
    let sabm = |hops| {
        along(Frame::command_u(id("VK2DOT"), id("W1AW"), Unnumbered::Sabm, Poll::Poll), hops)
    };
    let mut node = Passer::new();
    node.hears(VHF, &sabm(FROM_CALLER));
    node.runs(100);
    assert_eq!((node.sends(VHF), node.sends(UHF)), (vec![], vec![]), "never heard");

    node.hears(UHF, &beacon);
    node.hears(VHF, &sabm(FROM_CALLER));
    assert_eq!(node.sends(UHF), [sabm(TO_CALLER)]);
}

#[test]
fn a_call_to_a_destination_that_is_held_down_goes_by_the_route_it_has() {
    let mut node = Passer::new();
    node.announces("DB0FHN", b"3HB9AJ 0?150 \r");
    let held = node.station.flexnet.destinations().into_iter().filter(|to| to.held_down);
    assert_eq!(held.map(|to| to.cost.get()).collect::<Vec<_>>(), [150]);
    node.hears(VHF, &command(Unnumbered::Sabm, FROM_CALLER));
    assert_eq!(node.sends(UHF), [command(Unnumbered::Sabm, TO_CALLED)]);
}

#[test]
fn a_call_through_the_node_to_a_service_of_this_station_is_rung_here() {
    let mut node = Passer::new();
    let service = Address::Station(id("KZ2X-7"));
    let (_listener, calls) =
        node.station.switch.listeners().open(Kind::Ax25, service, Ports::Every);
    let mut answered = Vec::new();
    for (caller, through) in [("W1AW", "KZ2X-3"), ("VK2DOT", "KZ2X-4")] {
        let sabm = Frame::command_u(id("KZ2X-7"), id(caller), Unnumbered::Sabm, Poll::Poll);
        node.hears(VHF, &along(sabm, &[(through, false)]));
        answered.push(calls.accept_held());
        node.runs(1);
        let ua = Frame::response_u(id(caller), id("KZ2X-7"), Unnumbered::Ua, Final::Final);
        assert_eq!(node.sends(VHF), [along(ua, &[(through, true)])]);
    }
}

#[test]
fn a_call_through_an_address_a_client_has_bound_as_a_digipeater_rings_the_client() {
    let mut node = Passer::new();
    let digipeater = Address::Digipeater(id("KZ2X-7"));
    let (_listener, calls) =
        node.station.switch.listeners().open(Kind::Ax25, digipeater, Ports::Every);
    node.hears(VHF, &command(Unnumbered::Sabm, &[("KZ2X-7", false)]));
    assert!(calls.try_take().is_some());
    assert_eq!(node.sends(UHF), []);
}

#[test]
fn a_frame_for_a_connection_the_node_does_not_have_is_answered_with_dm() {
    let mut node = Passer::new();
    node.hears(VHF, &command(Unnumbered::Disc, FROM_CALLER));
    assert_eq!(node.sends(VHF), [answer(Unnumbered::Dm, TO_CALLER)]);
    assert_eq!(node.sends(UHF), []);
}

#[test]
fn a_callers_xid_is_answered_by_the_node_and_the_call_after_it_goes_on() {
    let mut node = Passer::new();
    node.hears(VHF, &command(Unnumbered::Xid, FROM_CALLER));
    let sent = node.sends(VHF);
    let [xid] = &sent[..] else { panic!("one answer, not {sent:?}") };
    assert_eq!(*xid, answer(Unnumbered::Xid, TO_CALLER).with_info(xid.info().clone()));
    assert_eq!(node.sends(UHF), []);

    node.hears(VHF, &command(Unnumbered::Sabme, FROM_CALLER));
    assert_eq!(node.sends(UHF), [command(Unnumbered::Sabme, TO_CALLED)]);
    node.hears(UHF, &answer(Unnumbered::Ua, FROM_CALLED));
    assert_eq!(node.sends(VHF), [answer(Unnumbered::Ua, TO_CALLER)]);
}

#[test]
fn a_ui_frame_through_the_node_goes_on_as_a_call_does() {
    let mut node = Passer::new();
    node.hears(VHF, &ui("W1AW", "HB9AJ-4", b"hello", FROM_CALLER));
    assert_eq!(node.sends(UHF), [ui("W1AW", "HB9AJ-4", b"hello", TO_CALLED)]);
    assert_eq!(node.sends(VHF), []);
}

#[test]
fn a_ui_frame_back_to_a_user_goes_to_the_port_the_user_was_heard_on() {
    let mut node = Passer::new();
    node.hears(VHF, &ui("W1AW", "HB9AJ-4", b"hello", FROM_CALLER));
    let _hello = node.sends(UHF);
    node.hears(UHF, &ui("HB9AJ-4", "W1AW", b"and to you", FROM_CALLED));
    assert_eq!(node.sends(VHF), [ui("HB9AJ-4", "W1AW", b"and to you", TO_CALLER)]);
    assert_eq!(node.sends(UHF), []);
}

#[test]
fn a_ui_frame_with_more_than_300_octets_of_information_is_dropped() {
    let mut node = Passer::new();
    node.hears(VHF, &ui("W1AW", "HB9AJ-4", &[b'x'; 300], FROM_CALLER));
    assert_eq!(node.sends(UHF), [ui("W1AW", "HB9AJ-4", &[b'x'; 300], TO_CALLED)]);
    node.hears(VHF, &ui("W1AW", "HB9AJ-4", &[b'x'; 301], FROM_CALLER));
    assert_eq!((node.sends(VHF), node.sends(UHF)), (vec![], vec![]));
}

#[test]
fn a_ui_frame_to_a_station_in_no_table_that_was_never_heard_is_dropped() {
    let mut node = Passer::new();
    node.hears(VHF, &ui("W1AW", "VK2DOT", b"hello", FROM_CALLER));
    assert_eq!((node.sends(VHF), node.sends(UHF)), (vec![], vec![]));
}

#[test]
fn a_ui_frame_through_the_node_to_an_address_a_client_has_bound_is_delivered_to_it() {
    let mut node = Passer::new();
    let bound = Address::Station(id("KZ2X-7"));
    let takes = Takes::Only(Listing { octets: [0xF0].into(), peers: vec![] });
    let (_listener, packets) =
        node.station.switch.listeners().open_taking(Kind::Ax25, bound, Ports::Every, takes);
    node.hears(VHF, &ui("W1AW", "KZ2X-7", b"hello", FROM_CALLER));
    let packet = packets.try_packet().expect("the frame is delivered");
    assert_eq!((packet.source, packet.info), (id("W1AW"), Bytes::from_static(b"hello")));
}

fn poll(from: &str, hops: Hops) -> Frame {
    ui(from, "HB9AJ-4", b"FlexNet-Search", hops)
}

fn dm(from: &str, to: &str, final_bit: Final, hops: Hops) -> Frame {
    along(Frame::response_u(id(to), id(from), Unnumbered::Dm, final_bit), hops)
}

#[test]
fn the_dm_that_answers_a_search_is_sent_on_along_the_path_of_the_search_reversed() {
    let mut node = Passer::new();
    let searching = [("VK2DOT", true), ("N7LEM-5", true), ("KZ2X-3", false)];
    node.hears(VHF, &poll("N7LEM", &searching));
    let sent = [("VK2DOT", true), ("N7LEM-5", true), ("KZ2X-3", true), ("DB0FHN", false)];
    assert_eq!(node.sends(UHF), [poll("N7LEM", &sent)]);
    assert_eq!(node.sends(VHF), []);

    let answering = [("DB0FHN", true), ("KZ2X-3", false), ("N7LEM-5", false), ("VK2DOT", false)];
    node.hears(UHF, &dm("HB9AJ-4", "N7LEM", Final::Final, &answering));
    let sent = [("KZ2X-3", true), ("N7LEM-5", false), ("VK2DOT", false)];
    assert_eq!(node.sends(VHF), [dm("HB9AJ-4", "N7LEM", Final::Final, &sent)]);
    assert_eq!(node.sends(UHF), []);
}

#[test]
fn a_poll_lets_one_dm_through() {
    let mut node = Passer::new();
    node.hears(VHF, &poll("W1AW", FROM_CALLER));
    assert_eq!(node.sends(UHF), [poll("W1AW", TO_CALLED)]);
    node.hears(UHF, &answer(Unnumbered::Dm, FROM_CALLED));
    assert_eq!(node.sends(VHF), [answer(Unnumbered::Dm, TO_CALLER)]);

    node.hears(UHF, &answer(Unnumbered::Dm, FROM_CALLED));
    assert_eq!((node.sends(VHF), node.sends(UHF)), (vec![], vec![]));
}

#[test]
fn a_dm_is_sent_on_until_30_seconds_after_the_poll() {
    let mut node = Passer::new();
    node.hears(VHF, &poll("W1AW", FROM_CALLER));
    node.runs(297);
    node.hears(UHF, &answer(Unnumbered::Dm, FROM_CALLED));
    assert_eq!(node.sends(VHF), [answer(Unnumbered::Dm, TO_CALLER)], "after 29.9 seconds");

    let mut node = Passer::new();
    node.hears(VHF, &poll("W1AW", FROM_CALLER));
    node.runs(298);
    node.hears(UHF, &answer(Unnumbered::Dm, FROM_CALLED));
    assert_eq!(node.sends(VHF), [], "after 30 seconds");
}

#[test]
fn a_dm_without_the_final_bit_is_not_sent_on_and_the_poll_can_still_be_answered() {
    let mut node = Passer::new();
    node.hears(VHF, &poll("W1AW", FROM_CALLER));
    assert_eq!(node.sends(UHF), [poll("W1AW", TO_CALLED)]);
    node.hears(UHF, &dm("HB9AJ-4", "W1AW", Final::NotFinal, FROM_CALLED));
    assert_eq!((node.sends(VHF), node.sends(UHF)), (vec![], vec![]));

    node.hears(UHF, &answer(Unnumbered::Dm, FROM_CALLED));
    assert_eq!(node.sends(VHF), [answer(Unnumbered::Dm, TO_CALLER)]);
}

#[test]
fn a_dm_after_a_ui_frame_without_the_poll_bit_is_not_sent_on() {
    let mut node = Passer::new();
    let kind = Unnumbered::Ui(Pid::NoLayer3);
    let not_polled = Frame::command_u(id("HB9AJ-4"), id("W1AW"), kind, Poll::NoPoll);
    node.hears(VHF, &along(not_polled.clone(), FROM_CALLER));
    assert_eq!(node.sends(UHF), [along(not_polled, TO_CALLED)]);
    node.hears(UHF, &answer(Unnumbered::Dm, FROM_CALLED));
    assert_eq!((node.sends(VHF), node.sends(UHF)), (vec![], vec![]));

    node.hears(VHF, &poll("W1AW", FROM_CALLER));
    node.hears(UHF, &answer(Unnumbered::Dm, FROM_CALLED));
    assert_eq!(node.sends(VHF), [answer(Unnumbered::Dm, TO_CALLER)]);
}

#[test]
fn a_dm_after_a_polled_ui_frame_that_the_node_dropped_is_not_sent_on() {
    let mut node = Passer::new();
    node.hears(VHF, &ui("W1AW", "HB9AJ-4", &[b'x'; 301], FROM_CALLER));
    node.hears(UHF, &answer(Unnumbered::Dm, FROM_CALLED));
    assert_eq!((node.sends(VHF), node.sends(UHF)), (vec![], vec![]));

    node.hears(VHF, &ui("W1AW", "HB9AJ-4", &[b'x'; 300], FROM_CALLER));
    node.hears(UHF, &answer(Unnumbered::Dm, FROM_CALLED));
    assert_eq!(node.sends(VHF), [answer(Unnumbered::Dm, TO_CALLER)]);
}

#[test]
fn a_dm_from_another_port_or_between_other_stations_is_not_sent_on() {
    let mut node = Passer::new();
    node.hears(VHF, &Frame::ui(id("BEACON"), id("W1AW-1"), &[], Pid::NoLayer3, b"here"));
    node.hears(VHF, &poll("W1AW", FROM_CALLER));
    assert_eq!(node.sends(UHF), [poll("W1AW", TO_CALLED)]);
    for (port, from, to) in
        [(VHF, "HB9AJ-4", "W1AW"), (UHF, "HB9AJ-5", "W1AW"), (UHF, "HB9AJ-4", "W1AW-1")]
    {
        node.hears(port, &dm(from, to, Final::Final, FROM_CALLED));
        assert_eq!((node.sends(VHF), node.sends(UHF)), (vec![], vec![]), "{from} to {to}");
    }

    node.hears(UHF, &answer(Unnumbered::Dm, FROM_CALLED));
    assert_eq!(node.sends(VHF), [answer(Unnumbered::Dm, TO_CALLER)]);
}

#[test]
fn a_poll_that_comes_while_64_are_remembered_is_sent_on_and_its_dm_is_not() {
    let mut node = Passer::new();
    let calls = (b'A'..=b'M').flat_map(|first| {
        (b'A'..=b'E').map(move |second| format!("W1{}{}", char::from(first), char::from(second)))
    });
    let calls: Vec<String> = calls.collect();
    assert_eq!(calls.len(), 65);
    for call in &calls {
        node.hears(VHF, &poll(call, FROM_CALLER));
        assert_eq!(node.sends(UHF), [poll(call, TO_CALLED)]);
    }

    let (last, remembered) = calls.split_last().expect("65 callsigns");
    node.hears(UHF, &dm("HB9AJ-4", last, Final::Final, FROM_CALLED));
    assert_eq!(node.sends(VHF), []);
    for call in remembered {
        node.hears(UHF, &dm("HB9AJ-4", call, Final::Final, FROM_CALLED));
        assert_eq!(node.sends(VHF), [dm("HB9AJ-4", call, Final::Final, TO_CALLER)]);
    }

    node.hears(VHF, &poll(last, FROM_CALLER));
    node.hears(UHF, &dm("HB9AJ-4", last, Final::Final, FROM_CALLED));
    assert_eq!(node.sends(VHF), [dm("HB9AJ-4", last, Final::Final, TO_CALLER)]);
}

#[test]
fn a_dm_from_the_far_station_of_a_connection_that_has_ended_is_not_sent_on() {
    let mut node = Passer::joined();
    let far_disc = Frame::command_u(id("W1AW"), id("HB9AJ-4"), Unnumbered::Disc, Poll::Poll);
    node.hears(UHF, &along(far_disc.clone(), FROM_CALLED));
    let acknowledged = Frame::response_u(id("HB9AJ-4"), id("W1AW"), Unnumbered::Ua, Final::Final);
    assert_eq!(node.sends(UHF), [along(acknowledged, TO_CALLED)]);
    assert_eq!(node.sends(VHF), [along(far_disc, TO_CALLER)]);

    node.hears(UHF, &answer(Unnumbered::Dm, FROM_CALLED));
    assert_eq!((node.sends(VHF), node.sends(UHF)), (vec![], vec![]));
}
