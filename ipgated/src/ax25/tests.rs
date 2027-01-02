// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::num::NonZeroU16;
use std::time::Duration;

use bytes::Bytes;
use packet_api::v1;
use urf::arp::{Operation, Packet};
use urf::ax25;
use urf::ax25::wire::{ClientPid, Listed, Pids};
use urf::packet::calls::{Ax25, Bind};
use urf::packet::double::{Double, Recorder, serve_at};
use urf::port;
use urf::station::testing::id;

use super::*;
use crate::config::{self, Mode, Neighbor, Path};

fn vhf() -> port::Name {
    "vhf".parse().unwrap()
}

fn interface() -> config::Ax25 {
    config::Ax25 {
        port: vhf(),
        id: id("KZ2X-7"),
        mode: Mode::Datagram,
        neighbors: BTreeMap::from([
            (id("W1AW-5"), Neighbor { mode: Some(Mode::Vc), via: Path::new(vec![]).unwrap() }),
            (
                id("N7LEM-1"),
                Neighbor {
                    mode: None,
                    via: Path::new(vec![id("RELAY-1"), id("RELAY-2")]).unwrap(),
                },
            ),
        ]),
        arp: BTreeMap::new(),
    }
}

async fn side() -> (Side, Recorder) {
    let (double, recorder) = Double::recording();
    let address = serve_at(double).await;
    let handle =
        urf::packet::Handle::register(urf::dial::dial(&address).await.unwrap()).await.unwrap();
    (Side::bind(handle, vhf(), interface()).await.unwrap(), recorder)
}

fn ipv4(to: Ipv4Addr) -> Bytes {
    let mut bytes = vec![0x45, 0, 0, 0x1D, 0, 1, 0, 0, 0x40, 0x11, 0, 0, 44, 0, 0, 1];
    bytes.extend_from_slice(&to.octets());
    bytes.extend_from_slice(&[0x30, 0x39, 0x00, 0x35, 0x00, 0x09, 0x00, 0x00, b'x']);
    Bytes::from(bytes)
}

fn named(call: &str, peers: Vec<urf::station::Id>) -> v1::BindRequest {
    let listed = Listed { pids: Pids::new([ClientPid::IP, ClientPid::ARP]).unwrap(), peers };
    let role = ax25::wire::Role::Station { station: id(call).into(), lists: Some(listed) };
    let name = ax25::wire::Name { role, ports: vec![vhf()] };
    let bind = Bind::<Ax25> { name, backlog: None, answer_time: None };
    v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Ax25(bind.into())) }
}

fn sent_ui(to: &str, via: &[&str], pid: ClientPid, info: Bytes) -> v1::SendPktRequest {
    let send = ax25::wire::Send {
        port: vhf(),
        source: id("KZ2X-7"),
        destination: id(to),
        via: ax25::wire::Path::new(via.iter().map(|call| id(call)).collect()).unwrap(),
        pid,
        info,
        mode: None,
    };
    v1::SendPktRequest { packet: Some(v1::send_pkt_request::Packet::Ax25(send.into())) }
}

#[tokio::test]
async fn the_interface_binds_its_address_and_qst_for_ip_and_arp() {
    let (_side, recorder) = side().await;
    assert_eq!(
        recorder.binds(),
        vec![named("KZ2X-7", vec![id("N7LEM-1"), id("W1AW-5")]), named("QST", vec![])]
    );
}

#[tokio::test]
async fn a_packet_for_a_station_goes_as_one_ui_frame_under_0xcc_through_its_digipeaters() {
    let (side, recorder) = side().await;
    let packet = ipv4(Ipv4Addr::new(44, 0, 0, 9));
    assert_eq!(side.send(id("N7LEM-1"), packet.clone()).await, Ok(()));
    assert_eq!(
        recorder.sent(),
        vec![sent_ui("N7LEM-1", &["RELAY-1", "RELAY-2"], ClientPid::IP, packet)]
    );
}

#[tokio::test]
async fn a_broadcast_goes_to_qst() {
    let (side, recorder) = side().await;
    let packet = ipv4(Ipv4Addr::new(44, 0, 0, 255));
    assert_eq!(side.send(station::Id::QST, packet.clone()).await, Ok(()));
    assert_eq!(recorder.sent(), vec![sent_ui("QST", &[], ClientPid::IP, packet)]);
}

#[tokio::test]
async fn a_packet_too_long_for_the_ports_frame_is_dropped_with_what_the_longest_path_leaves_of_it()
{
    let (side, recorder) = side().await;
    let packet = ipv4(Ipv4Addr::new(44, 0, 0, 2));
    recorder.refuses_longer_than(28);
    let refused = side.send(id("N7LEM-1"), packet.clone()).await;
    assert_eq!(refused, Err(Dropped::TooLong { largest: 14 }));
    recorder.refuses_longer_than(29);
    assert_eq!(side.send(id("N7LEM-1"), packet).await, Ok(()));
}

#[tokio::test]
async fn an_arp_request_goes_under_0xcd_to_qst_and_a_reply_to_its_station() {
    let (side, recorder) = side().await;
    let request = Packet {
        operation: Operation::Request,
        sender_hardware: id("KZ2X-7"),
        sender: Ipv4Addr::new(44, 0, 0, 1),
        target_hardware: None,
        target: Ipv4Addr::new(44, 0, 0, 9),
    };
    assert_eq!(side.ask(request).await, Ok(()));
    let reply =
        Packet { operation: Operation::Reply, target_hardware: Some(id("N7LEM-1")), ..request };
    assert_eq!(side.arp(id("N7LEM-1"), reply).await, Ok(()));
    let arp = |packet: &Packet| Bytes::from(urf::arp::encode(packet));
    assert_eq!(
        recorder.sent(),
        vec![
            sent_ui("QST", &[], ClientPid::ARP, arp(&request)),
            sent_ui("N7LEM-1", &["RELAY-1", "RELAY-2"], ClientPid::ARP, arp(&reply)),
        ]
    );
}

fn heard(to: &str, pid: u8, info: Bytes) -> ax25::wire::Received {
    ax25::wire::Received {
        port: vhf(),
        at: jiff::Timestamp::UNIX_EPOCH,
        source: id("N7LEM-1"),
        destination: id(to),
        via: vec![],
        pid,
        command: true,
        poll: false,
        info,
        reception: None,
    }
}

async fn next(side: &mut Side) -> Heard {
    tokio::time::timeout(Duration::from_secs(5), side.next()).await.unwrap().unwrap()
}

#[tokio::test]
async fn a_ui_frame_under_0xcc_is_a_packet_for_the_device_and_under_0xcd_an_arp_packet() {
    let (mut side, recorder) = side().await;
    let packet = ipv4(Ipv4Addr::new(44, 0, 0, 1));
    recorder.hears(0, heard("KZ2X-7", 0xCC, packet.clone()));
    assert_eq!(
        next(&mut side).await,
        Heard::Packet { from: id("N7LEM-1"), everyone: false, packet }
    );
    let request = Packet {
        operation: Operation::Request,
        sender_hardware: id("N7LEM-1"),
        sender: Ipv4Addr::new(44, 0, 0, 9),
        target_hardware: None,
        target: Ipv4Addr::new(44, 0, 0, 1),
    };
    recorder.hears(1, heard("QST", 0xCD, Bytes::from(urf::arp::encode(&request))));
    assert_eq!(next(&mut side).await, Heard::Arp(request));
}

#[tokio::test]
async fn a_frame_that_is_not_what_its_pid_says_is_unreadable() {
    let (mut side, recorder) = side().await;
    recorder.hears(0, heard("KZ2X-7", 0xCC, Bytes::from_static(&[0x60, 0, 0, 0])));
    recorder.hears(0, heard("KZ2X-7", 0xCD, Bytes::from_static(b"not arp")));
    assert_eq!(next(&mut side).await, Heard::Unreadable);
    assert_eq!(next(&mut side).await, Heard::Unreadable);
}

#[tokio::test]
async fn an_ipv6_packet_from_the_device_is_dropped_as_not_ipv4() {
    let (side, recorder) = side().await;
    let ipv6 = || Bytes::from_static(&[0x60, 0, 0, 0]);
    assert_eq!(side.send(id("N7LEM-1"), ipv6()).await, Err(Dropped::NotIpv4));
    assert_eq!(side.send(station::Id::QST, ipv6()).await, Err(Dropped::NotIpv4));
    assert_eq!(recorder.sent(), vec![]);
}

#[tokio::test]
async fn a_port_change_is_heard_as_the_ports_paclen() {
    let (mut side, recorder) = side().await;
    let port = urf::packet::link::Port {
        name: vhf(),
        offers: urf::packet::link::Offers::Wire,
        bit_rate: 1200,
        largest_frame: 256,
        largest_arngll_packet: NonZeroU16::new(256).unwrap(),
        paclen: NonZeroU16::new(160).unwrap(),
        arngll_protocol: None,
        loss: None,
        occupancy: None,
        effective_packet_size: None,
    };
    recorder.tells(0, v1::ax25::listen_event::Event::PortChanged(port.into()));
    assert_eq!(next(&mut side).await, Heard::Paclen(NonZeroU16::new(160).unwrap()));
}

#[tokio::test]
async fn the_side_hears_its_endpoints_lost_and_bound_again() {
    let (mut side, recorder) = side().await;
    recorder.refuse_binds_at(vec![id("KZ2X-7").into()]);
    recorder.end_registration();
    assert_eq!(next(&mut side).await, Heard::Bound(false));
    recorder.refuse_binds_at(vec![]);
    let bound = async { while next(&mut side).await != Heard::Bound(true) {} };
    tokio::time::timeout(Duration::from_secs(10), bound).await.expect("bound again in time");
}

#[tokio::test]
async fn the_side_finds_its_ports_paclen() {
    let (side, _recorder) = side().await;
    assert_eq!(side.paclen().await, NonZeroU16::new(256));
}

fn established(remote: &str, largest_packet: u32) -> ax25::wire::Established {
    ax25::wire::Established {
        remote: id(remote),
        local: id("KZ2X-7"),
        via: Path::new(vec![]).unwrap(),
        effective: ax25::wire::Effective {
            version: Some(ax25::wire::Version::V2_0),
            modulus: None,
            window: 4,
            n1: 256,
            paclen: 256,
            pid: 0xCC,
            compression: false,
        },
        largest_packet,
        link: urf::packet::link::Link {
            port: vhf(),
            medium: urf::packet::link::Medium::Wire,
            bit_rate: 1200,
            largest_frame: 256,
        },
    }
}

async fn connected(to: &str) -> (Side, Recorder) {
    let (mut side, recorder) = side().await;
    recorder.circuits_as(Some(established(to, 300)));
    side.connect(id(to));
    assert_eq!(next(&mut side).await, Heard::Connected(id(to)));
    (side, recorder)
}

async fn until<T>(what: impl Fn() -> Option<T>) -> T {
    let polled = async {
        loop {
            if let Some(found) = what() {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), polled).await.expect("in time")
}

fn ip_option() -> urf::packet::wire::Settings<ax25::wire::Setting> {
    urf::packet::wire::Settings::new(vec![ax25::wire::Setting::Pid(ClientPid::IP)]).unwrap()
}

#[tokio::test]
async fn a_connect_names_pid_0xcc_and_the_digipeaters_from_the_interfaces_endpoint() {
    let (_side, recorder) = connected("N7LEM-1").await;
    let dial = ax25::wire::Dial {
        destination: id("N7LEM-1"),
        ssid: None,
        via: Path::new(vec![id("RELAY-1"), id("RELAY-2")]).unwrap(),
        port: Some(vhf()),
        mode: None,
        options: ip_option(),
        behalf: None,
    };
    let connects = recorder.connects();
    assert_eq!(connects.len(), 1);
    assert_eq!(connects[0].dial, Some(dial.into()));
    let here = Bytes::from_static(&[b'e', 0, 0, 0, 0, 0, 0, 0, 1]);
    assert_eq!(connects[0].endpoint, Some(v1::ax25::Endpoint { descriptor: here }));
    assert_eq!(recorder.binds().len(), 2);
}

#[tokio::test]
async fn a_failed_connect_is_heard() {
    let (mut side, recorder) = side().await;
    recorder.circuits_as(None);
    side.connect(id("N7LEM-1"));
    assert_eq!(next(&mut side).await, Heard::Failed(id("N7LEM-1")));
}

#[tokio::test]
async fn a_packet_written_goes_on_the_circuit_and_one_past_the_largest_is_dropped() {
    let (side, recorder) = connected("N7LEM-1").await;
    let packet = ipv4(Ipv4Addr::new(44, 0, 0, 9));
    assert_eq!(side.write(id("N7LEM-1"), packet.clone()), Ok(()));
    assert_eq!(until(|| Some(recorder.written(0)).filter(|w| !w.is_empty())).await, vec![packet]);
    let long = Bytes::from(vec![0x45; 301]);
    assert_eq!(side.write(id("N7LEM-1"), long), Err(Dropped::TooLong { largest: 300 }));
    let unconnected = ipv4(Ipv4Addr::new(44, 0, 0, 5));
    assert_eq!(side.write(id("W1AW-5"), unconnected), Err(Dropped::Unsent));
}

fn carried(heard: Heard) -> (station::Id, Bytes) {
    let Heard::Carried { from, packet, .. } = heard else { panic!("{heard:?}") };
    (from, packet)
}

#[tokio::test]
async fn a_packet_on_a_circuit_is_heard_with_its_station() {
    let (mut side, recorder) = connected("N7LEM-1").await;
    let packet = ipv4(Ipv4Addr::new(44, 0, 0, 1));
    recorder.send_on(0, packet.clone());
    assert_eq!(carried(next(&mut side).await), (id("N7LEM-1"), packet));
}

#[tokio::test]
async fn a_disconnect_closes_the_circuit() {
    let (mut side, recorder) = connected("N7LEM-1").await;
    side.disconnect(id("N7LEM-1"));
    assert_eq!(next(&mut side).await, Heard::Closed(id("N7LEM-1")));
    assert_eq!(recorder.disconnects(0), 1);
}

#[tokio::test]
async fn a_circuit_the_far_end_closes_is_heard_closed() {
    let (mut side, recorder) = connected("N7LEM-1").await;
    recorder.close(0);
    assert_eq!(next(&mut side).await, Heard::Closed(id("N7LEM-1")));
}

fn caller(pid: ClientPid) -> ax25::wire::Caller {
    caller_from("W1AW-5", pid)
}

fn caller_from(remote: &str, pid: ClientPid) -> ax25::wire::Caller {
    ax25::wire::Caller {
        remote: id(remote),
        local: id("KZ2X-7"),
        via: Path::new(vec![]).unwrap(),
        link: established("W1AW-5", 300).link,
        version: Some(ax25::wire::Version::V2_0),
        rides_link: true,
        pid,
        behind: Path::DIRECT,
    }
}

#[tokio::test]
async fn a_ring_under_0xcc_is_answered_with_pid_0xcc_and_carries() {
    let (mut side, recorder) = side().await;
    recorder.circuits_as(Some(established("W1AW-5", 300)));
    recorder.rings(0, caller(ClientPid::IP));
    assert!(matches!(next(&mut side).await, Heard::Answered { from, .. } if from == id("W1AW-5")));
    let answers = recorder.answers();
    let Some(v1::answer_request::Protocol::Ax25(answer)) = &answers[0].protocol else {
        panic!("an AX.25 answer");
    };
    let options: Vec<v1::ax25::Option> = ip_option().iter().cloned().map(Into::into).collect();
    assert_eq!(answer.options, options);
    let packet = ipv4(Ipv4Addr::new(44, 0, 0, 1));
    recorder.send_on(0, packet.clone());
    assert_eq!(carried(next(&mut side).await), (id("W1AW-5"), packet));
}

#[tokio::test]
async fn a_ring_under_0xcd_is_rejected() {
    let (mut side, recorder) = side().await;
    tokio::spawn(async move { while side.next().await.is_some() {} });
    recorder.rings(0, caller(ClientPid::ARP));
    until(|| (recorder.rejects().len() == 1).then_some(())).await;
    assert_eq!(recorder.answers(), vec![]);
}

async fn with_a_reader() -> (Side, Recorder) {
    let (mut side, recorder) = connected("N7LEM-1").await;
    recorder.rings(0, caller_from("N7LEM-1", ClientPid::IP));
    let answered = next(&mut side).await;
    assert!(matches!(answered, Heard::Answered { from, .. } if from == id("N7LEM-1")));
    (side, recorder)
}

#[tokio::test]
async fn a_circuit_answered_while_one_is_up_is_read_and_both_stay() {
    let (mut side, recorder) = with_a_reader().await;
    let packet = ipv4(Ipv4Addr::new(44, 0, 0, 9));
    assert_eq!(side.write(id("N7LEM-1"), packet.clone()), Ok(()));
    assert_eq!(until(|| Some(recorder.written(0)).filter(|w| !w.is_empty())).await, vec![packet]);
    assert_eq!(recorder.written(1), Vec::<Bytes>::new());
    let heard = ipv4(Ipv4Addr::new(44, 0, 0, 1));
    recorder.send_on(1, heard.clone());
    assert_eq!(carried(next(&mut side).await), (id("N7LEM-1"), heard));
}

#[tokio::test]
async fn a_readers_close_leaves_the_sending_circuit() {
    let (mut side, recorder) = with_a_reader().await;
    recorder.close(1);
    let heard = ipv4(Ipv4Addr::new(44, 0, 0, 1));
    recorder.send_on(0, heard.clone());
    assert_eq!(carried(next(&mut side).await), (id("N7LEM-1"), heard));
    assert_eq!(side.write(id("N7LEM-1"), ipv4(Ipv4Addr::new(44, 0, 0, 9),)), Ok(()));
}

#[tokio::test]
async fn a_packet_is_heard_with_the_circuit_it_came_on() {
    let (mut side, recorder) = connected("N7LEM-1").await;
    recorder.rings(0, caller_from("N7LEM-1", ClientPid::IP));
    let Heard::Answered { from, circuit } = next(&mut side).await else { panic!("answered") };
    let packet = ipv4(Ipv4Addr::new(44, 0, 0, 1));
    recorder.send_on(1, packet.clone());
    assert_eq!(next(&mut side).await, Heard::Carried { from, circuit, packet });
}

#[tokio::test]
async fn to_stop_reading_a_circuit_disconnects_it_and_leaves_the_sending_circuit() {
    let (mut side, recorder) = connected("N7LEM-1").await;
    recorder.rings(0, caller_from("N7LEM-1", ClientPid::IP));
    let Heard::Answered { circuit, .. } = next(&mut side).await else { panic!("answered") };
    side.stop_reading(circuit);
    until(|| (recorder.disconnects(1) == 1).then_some(())).await;
    assert_eq!(recorder.disconnects(0), 0);
}

#[tokio::test]
async fn disconnecting_drops_only_the_sending_circuit() {
    let (mut side, recorder) = with_a_reader().await;
    side.disconnect(id("N7LEM-1"));
    assert_eq!(next(&mut side).await, Heard::Closed(id("N7LEM-1")));
    assert_eq!((recorder.disconnects(0), recorder.disconnects(1)), (1, 0));
}
