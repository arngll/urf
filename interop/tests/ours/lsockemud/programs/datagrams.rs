// SPDX-License-Identifier: ISC

use std::path::Path;

use bytes::Bytes;
use packet_api::v1;
use rax25_testkit::program::{Linking, Running};
use urf::types::ax25::Hop;
use urf::types::port;
use urf::types::station::testing::id;
use urf::wire::ax25::Received;

use crate::lsockemud::programs::SOURCES;
use crate::lsockemud::programs::calls::{INTERFACES, Station, established, until};

fn address(callsign: &str, ssid: u32) -> v1::ax25::Address {
    v1::ax25::Address { callsign: callsign.to_owned(), ssid }
}

fn heard(destination: &str, info: &'static [u8]) -> Received {
    Received {
        port: port::Name::parse("vhf").unwrap(),
        at: jiff::Timestamp::UNIX_EPOCH,
        source: id("N0CALL"),
        destination: id(destination),
        via: vec![Hop { id: id("G4KLX"), repeated: true }],
        pid: 0xf0,
        command: true,
        poll: false,
        info: Bytes::from_static(info),
        reception: None,
    }
}

fn sent(
    destination: v1::ax25::Address,
    via: v1::ax25::Address,
    ssid: u32,
    info: &'static [u8],
) -> v1::SendPktRequest {
    let send = v1::ax25::Send {
        port: "vhf".to_owned(),
        source: Some(address("KZ2X", ssid)),
        destination: Some(destination),
        via: vec![via],
        pid: 0xf0,
        info: Bytes::from_static(info),
        mode: None,
    };
    v1::SendPktRequest { packet: Some(v1::send_pkt_request::Packet::Ax25(send)) }
}

fn run(station: &Station, linking: Linking, mode: &str) -> Running {
    SOURCES.build("datagram.c", linking).start(station.lsockemud.path(), &[Path::new(mode)])
}

fn beacon(linking: Linking) {
    let station = Station::start(None);
    let expected = "socket: descriptor EDOM\n\
                    sendto(unbound): -1 EADDRNOTAVAIL\n\
                    bind: 0 EDOM\n\
                    sendto(15 octets): -1 EINVAL\n\
                    sendto: 5 EDOM\n\
                    close: 0 EDOM\n";
    assert_eq!(run(&station, linking, "beacon").output(), expected);
    let beacon = sent(address("BEACON", 0), address("WIDE1", 1), 7, b"hello");
    assert_eq!(station.recorder.sent(), [beacon]);
}

#[test]
fn a_beacon_sent_with_sendto_on_a_datagram_socket_is_the_unconnected_packet_packetd_sends() {
    beacon(Linking::Linked);
}

#[test]
fn a_beacon_sent_preloaded_is_the_unconnected_packet_packetd_sends() {
    beacon(Linking::Preloaded);
}

#[test]
fn a_beacon_sent_linked_statically_is_the_unconnected_packet_packetd_sends() {
    beacon(Linking::Static);
}

fn raw_receiver(linking: Linking) {
    let station = Station::start(None);
    let mut program = run(&station, linking, "raw");
    program.printed("socket: descriptor EDOM\nbind: 0 EDOM\n");
    station.recorder.hears(0, heard("KZ2X-1", b"hello"));
    station.recorder.hears(0, heard("KZ2X-1", b"hi"));
    let expected = "socket: descriptor EDOM\n\
                    bind: 0 EDOM\n\
                    recvfrom: 6 EDOM\n\
                    \x20 length: 72\n\
                    \x20 N0CALL via G4KLX\n\
                    \x20 data: f0 68 65 6c 6c 6f\n\
                    read: 3 EDOM\n\
                    \x20 data: f0 68 69\n\
                    close: 0 EDOM\n";
    assert_eq!(program.output(), expected);
}

#[test]
fn recvfrom_on_a_raw_socket_gives_the_pid_and_information_with_the_source_and_path() {
    raw_receiver(Linking::Linked);
}

#[test]
fn recvfrom_on_a_raw_socket_preloaded_gives_the_source_and_path_and_read_the_frame_alone() {
    raw_receiver(Linking::Preloaded);
}

#[test]
fn recvfrom_on_a_raw_socket_linked_statically_gives_the_source_and_path() {
    raw_receiver(Linking::Static);
}

fn connected(linking: Linking) {
    let station = Station::start(None);
    let mut program = run(&station, linking, "connected");
    program.printed(
        "socket: descriptor EDOM\n\
         bind: 0 EDOM\n\
         connect: 0 EDOM\n\
         write: 5 EDOM\n",
    );
    until(|| station.recorder.sent().len() == 1);
    station.recorder.hears(0, heard("KZ2X-1", b"reply"));
    let expected = "socket: descriptor EDOM\n\
                    bind: 0 EDOM\n\
                    connect: 0 EDOM\n\
                    write: 5 EDOM\n\
                    recvfrom: 5 EDOM\n\
                    \x20 length: 72\n\
                    \x20 N0CALL via G4KLX\n\
                    \x20 data: 72 65 70 6c 79\n\
                    getpeername: 0 EDOM\n\
                    \x20 length: 72\n\
                    \x20 N0CALL via G4KLX\n\
                    close: 0 EDOM\n";
    assert_eq!(program.output(), expected);
    let hello = sent(address("N0CALL", 0), address("G4KLX", 0), 1, b"hello");
    assert_eq!(station.recorder.sent(), [hello]);
}

#[test]
fn a_connected_datagram_socket_writes_to_its_peer_and_reads_what_its_peer_sends() {
    connected(Linking::Linked);
}

#[test]
fn a_connected_datagram_socket_preloaded_writes_to_its_peer_and_reads_from_it() {
    connected(Linking::Preloaded);
}

#[test]
fn a_connected_datagram_socket_linked_statically_writes_to_its_peer_and_reads_from_it() {
    connected(Linking::Static);
}

#[test]
fn a_datagram_socket_reads_a_frame_from_a_neighbor_with_the_option_without_its_first_octet() {
    let configured = format!(
        "{INTERFACES}\nneighbor \"N0CALL\" {{ options {{ drop-first-datagram-octet; }}; }}\n"
    );
    let station = Station::serving(&configured, "ax0");
    let program = run(&station, Linking::Linked, "connected");
    until(|| station.recorder.sent().len() == 1);
    station.recorder.hears(0, heard("KZ2X-1", b"reply"));
    let expected = "socket: descriptor EDOM\n\
                    bind: 0 EDOM\n\
                    connect: 0 EDOM\n\
                    write: 5 EDOM\n\
                    recvfrom: 4 EDOM\n\
                    \x20 length: 72\n\
                    \x20 N0CALL via G4KLX\n\
                    \x20 data: 65 70 6c 79\n\
                    getpeername: 0 EDOM\n\
                    \x20 length: 72\n\
                    \x20 N0CALL via G4KLX\n\
                    close: 0 EDOM\n";
    assert_eq!(program.output(), expected);
}

fn seqpacket(linking: Linking) {
    let station = Station::start(Some(established()));
    let expected = "socket: descriptor EDOM\n\
                    bind: 0 EDOM\n\
                    connect: 0 EDOM\n\
                    sendto(peer): 6 EDOM\n\
                    sendto(another): -1 EISCONN\n\
                    close: 0 EDOM\n";
    assert_eq!(run(&station, linking, "seqpacket").output(), expected);
    until(|| station.recorder.written(0) == [Bytes::from_static(b"hello\r")]);
}

#[test]
fn sendto_on_a_connected_sequenced_packet_socket_writes_to_its_peer_and_refuses_another() {
    seqpacket(Linking::Linked);
}

#[test]
fn sendto_on_a_sequenced_packet_socket_preloaded_writes_to_its_peer() {
    seqpacket(Linking::Preloaded);
}

#[test]
fn sendto_on_a_sequenced_packet_socket_linked_statically_writes_to_its_peer() {
    seqpacket(Linking::Static);
}
