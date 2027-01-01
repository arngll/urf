// SPDX-License-Identifier: ISC

use std::path::Path;
use std::process::Command;

use bytes::Bytes;
use packet_api::v1;
use rax25_testkit::program::{FORTIFIED, Linking, Program};
use urf::ax25;
use urf::monitor::Frame;
use urf::monitor::wire::{Event, Frame as Monitored, How, Observed, Seen};
use urf::port;
use urf::station::testing::id;
use urf_protocol::ax25::{ControlField, Pid, Poll, PollFinal, UnnumberedKind};

use crate::lsockemud::programs::SOURCES;
use crate::lsockemud::programs::calls::{Station, until};

const HEADER: &str = "00 84 8a 82 86 9e 9c e0 96 b4 64 b0 40 40 63 03 f0";
const SOCK_PACKET: &str = "socket(AF_PACKET, SOCK_PACKET, htons(ETH_P_AX25)): descriptor EDOM\n";
const SOCK_RAW: &str = "socket(AF_PACKET, SOCK_RAW, htons(ETH_P_AX25)): descriptor EDOM\n";
const AX0_HEARD: &str =
    "  family: 17 protocol: 0x0002 ifindex: 0x41580000 hatype: 3 pkttype: 0 halen: 0\n";

fn heard(info: &[u8]) -> Event {
    let frame = Frame {
        src: id("KZ2X-1"),
        dst: id("BEACON"),
        via: vec![],
        control: ControlField::U {
            kind: UnnumberedKind::Ui,
            poll_final: PollFinal::Poll(Poll::NoPoll),
        },
        pid: Some(Pid::NoLayer3),
        info: Bytes::copy_from_slice(info),
    };
    let observed = Observed {
        port: "vhf".parse::<port::Name>().unwrap(),
        at: jiff::Timestamp::UNIX_EPOCH,
        how: How::Received(None),
        octets: ax25::codec::Frame::from(&frame).encode(),
        frame: Monitored::Ax25(Seen { frame, modulus_known: false }),
    };
    Event::Observed(Box::new(observed))
}

fn monitoring(program: &Program, mode: &str, infos: &[&[u8]]) -> String {
    let station = Station::start(None);
    let running = program.start(station.lsockemud.path(), &[Path::new(mode)]);
    until(|| station.recorder.watching() == 1);
    for info in infos {
        station.recorder.observes(heard(info));
    }
    running.output()
}

fn packet_expected() -> String {
    format!(
        "{SOCK_PACKET}\
         recvfrom: 20 EDOM\n\
         \x20 address length: 18\n\
         \x20 hardware: 3 device: ax0 protocol: 0x0002\n\
         \x20 frame: {HEADER} 6f 6e 65\n\
         recvfrom(4 octets of address): 20 EDOM\n\
         \x20 address length: 18\n\
         \x20 address: 03 00 61 78 ee ee ee ee\n\
         \x20 frame: {HEADER} 74 77 6f\n\
         close: 0 EDOM\n"
    )
}

fn packet_socket(linking: Linking) {
    let program = SOURCES.build("monitor.c", linking);
    let output = monitoring(&program, "packet", &[b"one", b"two"]);
    assert_eq!(output, packet_expected());
}

#[test]
fn recvfrom_on_a_sock_packet_socket_gives_each_frame_with_its_interface_in_a_sockaddr_pkt() {
    packet_socket(Linking::Linked);
}

#[test]
fn recvfrom_on_a_sock_packet_socket_preloaded_gives_each_frame_with_its_sockaddr_pkt() {
    packet_socket(Linking::Preloaded);
}

#[test]
fn recvfrom_on_a_sock_packet_socket_linked_statically_gives_each_frame_with_its_sockaddr_pkt() {
    packet_socket(Linking::Static);
}

fn fortified_packet_socket(linking: Linking) {
    let program = SOURCES.build_with("monitor.c", linking, &FORTIFIED);
    let output = monitoring(&program, "packet", &[b"one", b"two"]);
    assert_eq!(output, packet_expected());
}

#[test]
fn a_fortified_recvfrom_on_a_sock_packet_socket_gives_each_frame_with_its_sockaddr_pkt() {
    fortified_packet_socket(Linking::Linked);
}

#[test]
fn a_fortified_recvfrom_preloaded_gives_each_frame_with_its_sockaddr_pkt() {
    fortified_packet_socket(Linking::Preloaded);
}

#[test]
fn a_fortified_recvfrom_linked_statically_gives_each_frame_with_its_sockaddr_pkt() {
    fortified_packet_socket(Linking::Static);
}

#[test]
fn a_fortified_recvfrom_whose_length_is_not_constant_calls_recvfrom_chk() {
    let program = SOURCES.build_with("monitor.c", Linking::Linked, &FORTIFIED);
    let nm = Command::new("nm")
        .args(["--undefined-only", "--just-symbols"])
        .arg(program.executable())
        .env("LC_ALL", "C")
        .output()
        .expect("nm runs");
    let symbols = String::from_utf8(nm.stdout).unwrap();
    let receives: Vec<&str> = symbols.lines().filter(|symbol| symbol.contains("recv")).collect();
    assert_eq!(receives, ["__recvfrom_chk", "recvmmsg", "recvmsg"]);
}

fn overflowing(linking: Linking) {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("lsockemud.sock");
    let program = SOURCES.build_with("monitor.c", linking, &FORTIFIED);
    let stderr = program.start(&missing, &[Path::new("overflow")]).aborted();
    assert_eq!(stderr, "*** buffer overflow detected ***: terminated\n");
}

#[test]
fn a_fortified_recvfrom_longer_than_its_buffer_ends_the_program_as_the_c_library_does() {
    overflowing(Linking::Linked);
}

#[test]
fn a_fortified_recvfrom_preloaded_longer_than_its_buffer_ends_the_program() {
    overflowing(Linking::Preloaded);
}

#[test]
fn a_fortified_recvfrom_linked_statically_longer_than_its_buffer_ends_the_program() {
    overflowing(Linking::Static);
}

fn raw_socket(linking: Linking) {
    let program = SOURCES.build("monitor.c", linking);
    let output = monitoring(&program, "raw", &[b"one", b"three", b"five", b"seven"]);
    let expected = format!(
        "{SOCK_RAW}\
         ioctl(TIOCINQ): 0 EDOM\n\
         \x20 waiting: 20\n\
         recvmsg(MSG_PEEK): 20 EDOM\n\
         \x20 namelen: 20 controllen: 0 flags: 0\n\
         {AX0_HEARD}\
         \x20 frame: {HEADER} 6f 6e 65\n\
         recvmsg: 20 EDOM\n\
         \x20 namelen: 20 controllen: 0 flags: 0\n\
         {AX0_HEARD}\
         \x20 frame: {HEADER} 6f 6e 65\n\
         recvmsg(8 octets): 8 EDOM\n\
         \x20 namelen: 20 controllen: 0 flags: 0x20\n\
         {AX0_HEARD}\
         \x20 frame: 00 84 8a 82 86 9e 9c e0\n\
         recvmmsg: 2 EDOM\n\
         \x20 [0] length: 21\n\
         \x20 namelen: 20 controllen: 0 flags: 0\n\
         {AX0_HEARD}\
         \x20 frame: {HEADER} 66 69 76 65\n\
         \x20 [1] length: 22\n\
         \x20 namelen: 20 controllen: 0 flags: 0\n\
         {AX0_HEARD}\
         \x20 frame: {HEADER} 73 65 76 65 6e\n\
         ioctl(TIOCINQ): 0 EDOM\n\
         \x20 waiting: 0\n\
         close: 0 EDOM\n"
    );
    assert_eq!(output, expected);
}

#[test]
fn recvmsg_on_a_sock_raw_socket_gives_each_frame_with_a_sockaddr_ll_and_no_control_data() {
    raw_socket(Linking::Linked);
}

#[test]
fn recvmsg_on_a_sock_raw_socket_preloaded_gives_each_frame_with_a_sockaddr_ll() {
    raw_socket(Linking::Preloaded);
}

#[test]
fn recvmsg_on_a_sock_raw_socket_linked_statically_gives_each_frame_with_a_sockaddr_ll() {
    raw_socket(Linking::Static);
}

fn plain_reads(linking: Linking) {
    let program = SOURCES.build("monitor.c", linking);
    let numbered: Vec<Vec<u8>> = (0..100).map(|n| format!("{n:03}").into_bytes()).collect();
    let mut infos: Vec<&[u8]> = vec![b"one", b"two"];
    infos.extend(numbered.iter().map(Vec::as_slice));
    let output = monitoring(&program, "plain", &infos);
    let expected = format!(
        "{SOCK_PACKET}\
         \x20 descriptors gained: 1\n\
         read: 20 EDOM\n\
         \x20 frame: {HEADER} 6f 6e 65\n\
         recvfrom(NULL): 20 EDOM\n\
         \x20 frame: {HEADER} 74 77 6f\n\
         frames: 100\n\
         \x20 descriptors gained: 1\n\
         close: 0 EDOM\n"
    );
    assert_eq!(output, expected);
}

#[test]
fn a_frame_read_without_its_address_is_the_frame_alone_and_no_descriptor_is_left_open() {
    plain_reads(Linking::Linked);
}

#[test]
fn a_frame_read_without_its_address_preloaded_leaves_no_descriptor_open() {
    plain_reads(Linking::Preloaded);
}

#[test]
fn a_frame_read_without_its_address_linked_statically_leaves_no_descriptor_open() {
    plain_reads(Linking::Static);
}

fn raw_frame(info: &'static [u8]) -> v1::SendPktRequest {
    let unnumbered =
        v1::ax25::Unnumbered { kind: v1::ax25::unnumbered::Kind::Ui.into(), poll_final: false };
    let frame = v1::ax25::Frame {
        destination: Some(v1::ax25::Address { callsign: "BEACON".to_owned(), ssid: 0 }),
        source: Some(v1::ax25::Address { callsign: "KZ2X".to_owned(), ssid: 1 }),
        via: vec![],
        command: true,
        control: Some(v1::ax25::FrameControl {
            kind: Some(v1::ax25::frame_control::Kind::U(unnumbered)),
        }),
        modulus: None,
        pid: Some(0xf0),
        info: Bytes::from_static(info),
    };
    let raw = v1::ax25::SendRaw { port: "vhf".to_owned(), frame: Some(frame), mode: None };
    v1::SendPktRequest { packet: Some(v1::send_pkt_request::Packet::Ax25Raw(raw)) }
}

fn sending(linking: Linking) {
    let station = Station::start(None);
    let program = SOURCES.build("monitor.c", linking);
    let running = program.start(station.lsockemud.path(), &[Path::new("send")]);
    let expected = format!(
        "{SOCK_PACKET}\
         sendto: 19 EDOM\n\
         sendmsg: 19 EDOM\n\
         sendmmsg: 2 EDOM\n\
         \x20 lengths: 19 19\n\
         sendto(no address): 19 EDOM\n\
         sendto(70000 octets): -1 EMSGSIZE\n\
         close: 0 EDOM\n"
    );
    assert_eq!(running.output(), expected);
    let sent = [b"hi", b"ho", b"ha", b"he"].map(|info| raw_frame(info));
    assert_eq!(station.recorder.sent(), sent);
}

#[test]
fn a_frame_sent_to_an_interface_on_a_packet_socket_is_sent_raw_by_packetd() {
    sending(Linking::Linked);
}

#[test]
fn a_frame_sent_to_an_interface_preloaded_is_sent_raw_by_packetd() {
    sending(Linking::Preloaded);
}

#[test]
fn a_frame_sent_to_an_interface_linked_statically_is_sent_raw_by_packetd() {
    sending(Linking::Static);
}

const OPENED: &str = "\
axmon_open: 0 EDOM
  nfd 1 mask 0x1 alive 1
  0: open framed 0 kind 0
  1: closed framed 0 kind 0
  2: closed framed 0 kind 0
getsockname: 0 EDOM
  device: \"\"
axmon_open: 0 EDOM
  nfd 1 mask 0x1 alive 1
  0: open framed 0 kind 0
  1: closed framed 0 kind 0
  2: closed framed 0 kind 0
getsockname: 0 EDOM
  device: \"ax0\"
";

fn heard_and_closed() -> String {
    format!(
        "axmon_poll: 1 EDOM\n\
         \x20 ready 0x1\n\
         axmon_read: 20 EDOM\n\
         \x20 frame: {HEADER} 6f 6e 65\n\
         \x20 device: \"ax0\"\n\
         axmon_read(no address): -1 E2BIG\n\
         \x20 nfd 0 mask 0 alive 0\n\
         \x20 0: closed framed 0 kind 0\n\
         \x20 1: closed framed 0 kind 0\n\
         \x20 2: closed framed 0 kind 0\n"
    )
}

#[test]
fn axmon_open_monitors_every_interface_or_the_one_of_the_port_named() {
    let station = Station::start(None);
    let directory = tempfile::tempdir().unwrap();
    let axports = directory.path().join("axports");
    std::fs::write(&axports, "radio KZ2X-1 9600 256 2 2m\n").unwrap();
    let program = SOURCES.build("axmon_open.c", Linking::Linked);
    let mut running = program.start_with_ports(station.lsockemud.path(), &axports);
    running.printed(OPENED);
    until(|| station.recorder.watching() == 2);
    for info in [b"one", b"two"] {
        station.recorder.observes(heard(info));
    }
    let heard = heard_and_closed();
    assert_eq!(running.output(), format!("{OPENED}{heard}{heard}"));
}
