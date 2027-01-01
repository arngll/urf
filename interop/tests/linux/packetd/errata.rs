// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use tokio::runtime::Runtime;
use urf::monitor::Frame;
use urf::packet::Received;
use urf::packet::calls::Rose;
use urf::rose::codec::facility::{Facilities, Party};
use urf::rose::codec::packet::{Cause, InterruptData, Lci, Packet, PacketBody, RestartCause};
use urf_protocol::seq::{Mod8, Seq};

use crate::packetd::frames::{
    Sent, between, described, every, information, reassembled, rose, rose_octets, sent,
};
use crate::packetd::peer::Peer;
use crate::packetd::rose::{
    ADDRESS, GUEST_ADDRESS, LINUX_OPTIONS, NEIGHBOR, rose_call, routed, routed_with,
};
use crate::packetd::station::{CALL, GuestAndPacketd, PORT, axudp};
use interop::guest::Guest;
use interop::packetd::{
    Address, ChildGuard, Ether, Listening, LogDir, Packetd, Station, Taken, bins, listening,
    log_dir, rose_listen, station, x121,
};

const ON_THE_LINK: [&str; 2] = [CALL, NEIGHBOR];
const FROM_PACKETD: Sent = Sent { from: CALL, to: NEIGHBOR };
const FROM_THE_GUEST: Sent = Sent { from: NEIGHBOR, to: CALL };

struct Ends {
    guest: String,
    packetd: String,
}

#[derive(Debug, PartialEq, Eq)]
struct Seen {
    guest: String,
    packetd: String,
    fields: Vec<String>,
    packets: Vec<String>,
}

fn without(option: &str) -> Vec<&'static str> {
    LINUX_OPTIONS.into_iter().filter(|named| *named != option).collect()
}

fn owned(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|line| (*line).to_owned()).collect()
}

fn digits(length: usize) -> String {
    "0123456789".chars().cycle().take(length).collect()
}

async fn first_delivery(mut taken: Taken<Rose>) -> String {
    let what = loop {
        match taken.circuit.recv().await {
            Received::Packet(data) => break format!("packet {}", text(&data)),
            Received::Reset(_) => break "a reset".to_owned(),
            Received::Closed(_) => return "closed".to_owned(),
            Received::Under(_)
            | Received::Qualified(_)
            | Received::Interrupt(_)
            | Received::Lost(_)
            | Received::Dropped(_)
            | Received::Through(_) => {}
        }
    };
    taken.hang_up().await;
    what
}

fn text(octets: &[u8]) -> String {
    format!("{:?}", String::from_utf8_lossy(octets))
}

async fn told(mut taken: Taken<Rose>) -> Vec<String> {
    let mut told = Vec::new();
    loop {
        let Ok(received) = tokio::time::timeout(TOLD, taken.circuit.recv()).await else {
            told.push("nothing more".to_owned());
            return told;
        };
        match received {
            Received::Packet(data) => told.push(format!("packet {}", text(&data))),
            Received::Interrupt(data) => told.push(format!("interrupt {}", text(data.as_bytes()))),
            Received::Reset(cause) => told.push(format!("reset, {cause}")),
            Received::Closed(closed) => {
                told.push(format!("closed: {closed}"));
                return told;
            }
            Received::Under(_)
            | Received::Qualified(_)
            | Received::Lost(_)
            | Received::Dropped(_)
            | Received::Through(_) => {}
        }
    }
}

async fn answered(listener: Listening<Rose>) -> String {
    first_delivery(listener.accept().await).await
}

fn listen(linux: &GuestAndPacketd) -> tokio::task::JoinHandle<String> {
    let listener =
        linux.runtime.block_on(listening(&linux.client_socket, rose_listen("K1URF-9", ADDRESS)));
    linux.runtime.spawn(answered(listener))
}

fn call_args<'a>(actions: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["rose", "call", GUEST_ADDRESS, "VM1LNX-6", ADDRESS, "K1URF-9"];
    args.extend(actions);
    args
}

fn guest_calls_and_writes(linux: &GuestAndPacketd, actions: &[&str]) -> Ends {
    let server = listen(linux);
    let caller = linux.guest.spawn("caller", "sock", &call_args(actions));
    let guest = caller.exited(Duration::from_secs(60));
    let packetd = linux.within("packetd's listener", server).unwrap();
    Ends { guest, packetd }
}

fn packetd_calls_and_guest_writes(linux: &GuestAndPacketd, length: &str) -> Ends {
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["rose", "listen", GUEST_ADDRESS, "VM1LNX-5", "fill", length, "drain"],
    );
    listener.wait_for("listening\n");
    let packetd = linux.within("packetd's call", async {
        first_delivery(rose_call(&linux.client_socket, "K1URF-5", "VM1LNX-5").await).await
    });
    Ends { guest: listener.exited(Duration::from_secs(30)), packetd }
}

async fn sends_263_octets(call: Taken<Rose>) -> String {
    let largest = call.circuit.writer().largest_packet();
    let sent = call.circuit.send(Bytes::from(digits(263))).await;
    call.hang_up().await;
    format!("largest packet {largest}, {sent:?}")
}

fn packetd_sends(options: &[&str]) -> (GuestAndPacketd, Ends) {
    packetd_sends_on(routed(options))
}

fn packetd_sends_on(linux: GuestAndPacketd) -> (GuestAndPacketd, Ends) {
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["rose", "listen", GUEST_ADDRESS, "VM1LNX-5", "drain"],
    );
    listener.wait_for("listening\n");
    let packetd = linux.within("packetd's call", async {
        sends_263_octets(rose_call(&linux.client_socket, "K1URF-5", "VM1LNX-5").await).await
    });
    let guest = listener.exited(Duration::from_secs(30));
    (linux, Ends { guest, packetd })
}

fn packets_by_sender(frames: &[Frame]) -> Vec<String> {
    [rose(&sent(frames, FROM_PACKETD)), rose(&sent(frames, FROM_THE_GUEST))].concat()
}

fn from_the_long_field_on(frames: &[Frame]) -> Vec<String> {
    let every = every(&between(frames, ON_THE_LINK));
    let long = every.iter().position(|frame| frame.ends_with("pid 01 260 octets"));
    long.map_or_else(Vec::new, |long| every[long..].to_vec())
}

#[test]
fn r1_without_long_info_fields_packetd_establishes_the_link_again_for_the_260_octet_i_frame() {
    let mut linux = routed(&without("long_info_fields"));
    let _server = listen(&linux);
    let _caller = linux.guest.spawn("caller", "sock", &call_args(&["fill", "257", "drain"]));
    let frames = linux.frames_until(|frames| from_the_long_field_on(frames).len() >= 3);

    let expected = [
        "VM1LNX-1>K1URF I s2 r2 pid 01 260 octets",
        "K1URF>VM1LNX-1 SABME p",
        "VM1LNX-1>K1URF UA f",
    ];
    assert_eq!(from_the_long_field_on(&frames)[..3], expected, "{}", linux.log());
    assert!(
        linux.log_says("code=O: an I field of 260 octets, longer than the 256 the link takes"),
        "{}",
        linux.log()
    );
}

#[test]
fn r1_r3_with_the_options_packetd_takes_257_octets_written_on_a_call_it_placed() {
    let mut linux = routed(&LINUX_OPTIONS);
    let Ends { guest, packetd } = packetd_calls_and_guest_writes(&linux, "257");
    let frames = linux.frames();
    let seen = Seen {
        guest,
        packetd,
        fields: information(&sent(&frames, FROM_THE_GUEST)),
        packets: rose(&between(&frames, ON_THE_LINK)),
    };
    let expected = Seen {
        guest:
            "listening\naccepted from K1URF-5 at 2080175502\nwrote 257\nread: ENOTCONN\nclosed\n"
                .to_owned(),
        packetd: format!("packet \"{}\"", digits(257)),
        fields: owned(&[
            "pid 01 3 octets",
            "pid 01 5 octets",
            "pid 01 260 octets",
            "pid 01 3 octets",
        ]),
        packets: owned(&[
            "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF restart confirmation",
            "K1URF>VM1LNX-1 call request 50: K1URF-5 at 2080175502 to VM1LNX-5 at 2080175501",
            "VM1LNX-1>K1URF call accepted 50",
            "VM1LNX-1>K1URF data 50 s0 r0 257 octets",
            "K1URF>VM1LNX-1 clear request 50: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF clear confirmation 50",
        ]),
    };
    assert_eq!(seen, expected, "{}", linux.log());
}

#[test]
fn r2_r3_700_octets_go_as_three_segments_of_one_703_octet_packet_that_packetd_takes_with_the_options()
 {
    let mut linux = routed(&LINUX_OPTIONS);
    let Ends { guest, packetd } = packetd_calls_and_guest_writes(&linux, "700");
    let frames = linux.frames();
    let seen = Seen {
        guest,
        packetd,
        fields: information(&sent(&frames, FROM_THE_GUEST)),
        packets: rose(&between(&frames, ON_THE_LINK)),
    };
    let expected = Seen {
        guest:
            "listening\naccepted from K1URF-5 at 2080175502\nwrote 700\nread: ENOTCONN\nclosed\n"
                .to_owned(),
        packetd: format!("packet \"{}\"", digits(700)),
        fields: owned(&[
            "pid 01 3 octets",
            "pid 01 5 octets",
            "pid 08 259 octets",
            "pid 08 259 octets",
            "pid 08 189 octets",
            "pid 01 3 octets",
        ]),
        packets: owned(&[
            "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF restart confirmation",
            "K1URF>VM1LNX-1 call request 50: K1URF-5 at 2080175502 to VM1LNX-5 at 2080175501",
            "VM1LNX-1>K1URF call accepted 50",
            "K1URF>VM1LNX-1 clear request 50: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF clear confirmation 50",
        ]),
    };
    assert_eq!(seen, expected, "{}", linux.log());
    assert_eq!(
        reassembled(&sent(&frames, FROM_THE_GUEST)),
        ["703 octets: data 50 s0 r0 700 octets"]
    );
}

#[test]
fn r1_r3_with_the_options_packetd_takes_257_octets_written_on_a_call_it_answered() {
    let mut linux = routed(&LINUX_OPTIONS);
    let Ends { guest, packetd } = guest_calls_and_writes(&linux, &["fill", "257", "drain"]);
    let frames = linux.frames();
    let seen = Seen {
        guest,
        packetd,
        fields: information(&sent(&frames, FROM_THE_GUEST)),
        packets: rose(&between(&frames, ON_THE_LINK)),
    };
    let expected = Seen {
        guest: "connected\nwrote 257\nread: ENOTCONN\nclosed\n".to_owned(),
        packetd: format!("packet \"{}\"", digits(257)),
        fields: owned(&[
            "pid 01 3 octets",
            "pid 01 61 octets",
            "pid 01 260 octets",
            "pid 01 3 octets",
        ]),
        packets: owned(&[
            "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF restart confirmation",
            "VM1LNX-1>K1URF call request 1: VM1LNX-6 at 2080175501 to K1URF-9 at 2080175502",
            "K1URF>VM1LNX-1 call accepted 1",
            "VM1LNX-1>K1URF data 1 s0 r0 257 octets",
            "K1URF>VM1LNX-1 clear request 1: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF clear confirmation 1",
        ]),
    };
    assert_eq!(seen, expected, "{}", linux.log());
}

#[test]
fn r2_without_segment_unnegotiated_packetd_drops_the_segments_and_resets_on_the_next_packet() {
    let mut linux = routed(&without("segment_unnegotiated"));
    let Ends { guest, packetd } =
        guest_calls_and_writes(&linux, &["fill", "700", "write", "after\\r", "drain"]);
    let frames = linux.frames();
    let seen = Seen {
        guest,
        packetd,
        fields: information(&sent(&frames, FROM_THE_GUEST)),
        packets: packets_by_sender(&frames),
    };
    let expected = Seen {
        guest: "connected\nwrote 700\nwrote 6\nread: ENOTCONN\nclosed\n".to_owned(),
        packetd: "a reset".to_owned(),
        fields: owned(&[
            "pid 01 3 octets",
            "pid 01 61 octets",
            "pid 08 259 octets",
            "pid 08 259 octets",
            "pid 08 189 octets",
            "pid 01 9 octets",
            "pid 01 3 octets",
            "pid 08 259 octets",
            "pid 08 259 octets",
            "pid 08 189 octets",
            "pid 01 9 octets",
            "pid 01 3 octets",
        ]),
        packets: owned(&[
            "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
            "K1URF>VM1LNX-1 call accepted 1",
            "K1URF>VM1LNX-1 RR 1 r0",
            "K1URF>VM1LNX-1 reset request 1: local procedure error, diagnostic 1",
            "K1URF>VM1LNX-1 clear request 1: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF restart confirmation",
            "VM1LNX-1>K1URF call request 1: VM1LNX-6 at 2080175501 to K1URF-9 at 2080175502",
            "VM1LNX-1>K1URF data 1 s1 r0 6 octets",
            "VM1LNX-1>K1URF reset confirmation 1",
            "VM1LNX-1>K1URF data 1 s1 r0 6 octets",
            "VM1LNX-1>K1URF clear confirmation 1",
        ]),
    };
    assert_eq!(seen, expected, "{}", linux.log());
    assert_eq!(
        reassembled(&sent(&frames, FROM_THE_GUEST)),
        ["703 octets: data 1 s0 r0 700 octets", "703 octets: data 1 s0 r0 700 octets"]
    );
}

#[test]
fn r3_without_long_data_packets_packetd_resets_the_call_for_the_703_octet_packet() {
    let mut linux = routed(&without("long_data_packets"));
    let Ends { guest, packetd } = guest_calls_and_writes(&linux, &["fill", "700", "drain"]);
    let frames = linux.frames();
    let seen = Seen {
        guest,
        packetd,
        fields: information(&sent(&frames, FROM_THE_GUEST)),
        packets: packets_by_sender(&frames),
    };
    let expected = Seen {
        guest: "connected\nwrote 700\nread: ENOTCONN\nclosed\n".to_owned(),
        packetd: "a reset".to_owned(),
        fields: owned(&[
            "pid 01 3 octets",
            "pid 01 61 octets",
            "pid 08 259 octets",
            "pid 08 259 octets",
            "pid 08 189 octets",
            "pid 01 3 octets",
            "pid 08 259 octets",
            "pid 08 259 octets",
            "pid 08 189 octets",
            "pid 01 3 octets",
        ]),
        packets: owned(&[
            "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
            "K1URF>VM1LNX-1 call accepted 1",
            "K1URF>VM1LNX-1 reset request 1: local procedure error, diagnostic 39",
            "K1URF>VM1LNX-1 clear request 1: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF restart confirmation",
            "VM1LNX-1>K1URF call request 1: VM1LNX-6 at 2080175501 to K1URF-9 at 2080175502",
            "VM1LNX-1>K1URF reset confirmation 1",
            "VM1LNX-1>K1URF clear confirmation 1",
        ]),
    };
    assert_eq!(seen, expected, "{}", linux.log());
    assert_eq!(
        reassembled(&sent(&frames, FROM_THE_GUEST)),
        ["703 octets: data 1 s0 r0 700 octets", "703 octets: data 1 s0 r0 700 octets"]
    );
}

#[test]
fn r3_r4_without_message_per_packet_packetd_splits_263_octets_and_linux_reads_253_then_10() {
    let (mut linux, Ends { guest, packetd }) = packetd_sends(&without("message_per_packet"));
    let frames = linux.frames();
    let seen = Seen {
        guest,
        packetd,
        fields: information(&sent(&frames, FROM_PACKETD)),
        packets: rose(&between(&frames, ON_THE_LINK)),
    };
    let expected = Seen {
        guest: format!(
            "listening\naccepted from K1URF-5 at 2080175502\nread 253 \"{}\"\nread 10 \"3456789012\"\nread: ENOTCONN\nclosed\n",
            digits(253)
        ),
        packetd: "largest packet 32639, Ok(())".to_owned(),
        fields: owned(&[
            "pid 01 5 octets",
            "pid 01 61 octets",
            "pid 01 256 octets",
            "pid 01 13 octets",
            "pid 01 5 octets",
        ]),
        packets: owned(&[
            "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF restart confirmation",
            "K1URF>VM1LNX-1 call request 50: K1URF-5 at 2080175502 to VM1LNX-5 at 2080175501",
            "VM1LNX-1>K1URF call accepted 50",
            "K1URF>VM1LNX-1 data 50 s0 r0 M 253 octets",
            "K1URF>VM1LNX-1 data 50 s1 r0 10 octets",
            "VM1LNX-1>K1URF RR 50 r2",
            "K1URF>VM1LNX-1 clear request 50: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF clear confirmation 50",
        ]),
    };
    assert_eq!(seen, expected, "{}", linux.log());
}

#[test]
fn r3_r4_with_message_per_packet_packetd_sends_263_octets_as_one_packet_that_linux_reads_whole() {
    linux_reads_263_octets_whole(packetd_sends(&LINUX_OPTIONS));
}

#[test]
fn r3_r4_with_message_per_packet_on_a_prefix_alone_linux_reads_263_octets_whole() {
    let link = ["long_info_fields", "segment_unnegotiated"];
    let linux = routed_with(
        Guest::reset(),
        &link,
        &["prefix \"2080\" { options { message_per_packet; }; }"],
    );
    linux_reads_263_octets_whole(packetd_sends_on(linux));
}

fn linux_reads_263_octets_whole((mut linux, ends): (GuestAndPacketd, Ends)) {
    let Ends { guest, packetd } = ends;
    let frames = linux.frames();
    let seen = Seen {
        guest,
        packetd,
        fields: information(&sent(&frames, FROM_PACKETD)),
        packets: rose(&between(&frames, ON_THE_LINK)),
    };
    let expected = Seen {
        guest: format!(
            "listening\naccepted from K1URF-5 at 2080175502\nread 263 \"{}\"\nread: ENOTCONN\nclosed\n",
            digits(263)
        ),
        packetd: "largest packet 32636, Ok(())".to_owned(),
        fields: owned(&[
            "pid 01 5 octets",
            "pid 01 61 octets",
            "pid 08 256 octets",
            "pid 08 13 octets",
            "pid 01 5 octets",
        ]),
        packets: owned(&[
            "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF restart confirmation",
            "K1URF>VM1LNX-1 call request 50: K1URF-5 at 2080175502 to VM1LNX-5 at 2080175501",
            "VM1LNX-1>K1URF call accepted 50",
            "VM1LNX-1>K1URF RR 50 r1",
            "K1URF>VM1LNX-1 clear request 50: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF clear confirmation 50",
        ]),
    };
    assert_eq!(seen, expected, "{}", linux.log());
    assert_eq!(reassembled(&sent(&frames, FROM_PACKETD)), ["266 octets: data 50 s0 r0 263 octets"]);
}

#[test]
fn r3_r4_with_message_per_packet_packetd_sends_263_octets_as_one_packet_on_a_call_it_answered() {
    let mut linux = routed(&LINUX_OPTIONS);
    let listener =
        linux.runtime.block_on(listening(&linux.client_socket, rose_listen("K1URF-9", ADDRESS)));
    let server =
        linux.runtime.spawn(async move { sends_263_octets(listener.accept().await).await });
    let caller = linux.guest.spawn("caller", "sock", &call_args(&["drain"]));
    let guest = caller.exited(Duration::from_secs(60));
    let packetd = linux.within("packetd's listener", server).unwrap();
    let frames = linux.frames();
    let seen = Seen {
        guest,
        packetd,
        fields: information(&sent(&frames, FROM_PACKETD)),
        packets: rose(&between(&frames, ON_THE_LINK)),
    };
    let expected = Seen {
        guest: format!("connected\nread 263 \"{}\"\nread: ENOTCONN\nclosed\n", digits(263)),
        packetd: "largest packet 32636, Ok(())".to_owned(),
        fields: owned(&[
            "pid 01 5 octets",
            "pid 01 5 octets",
            "pid 08 256 octets",
            "pid 08 13 octets",
            "pid 01 5 octets",
        ]),
        packets: owned(&[
            "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF restart confirmation",
            "VM1LNX-1>K1URF call request 1: VM1LNX-6 at 2080175501 to K1URF-9 at 2080175502",
            "K1URF>VM1LNX-1 call accepted 1",
            "VM1LNX-1>K1URF RR 1 r1",
            "K1URF>VM1LNX-1 clear request 1: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF clear confirmation 1",
        ]),
    };
    assert_eq!(seen, expected, "{}", linux.log());
    assert_eq!(reassembled(&sent(&frames, FROM_PACKETD)), ["266 octets: data 1 s0 r0 263 octets"]);
}

fn transmitted(guest: &Guest) -> u64 {
    let count = guest.run("cat /sys/class/net/rose0/statistics/tx_packets");
    count.trim().parse().expect("a packet count")
}

#[test]
fn r6_three_pings_through_rose0_count_as_transmitted_and_none_reaches_the_channel() {
    let mut linux = GuestAndPacketd::start(Guest::reset(), |station| station);
    linux.guest.run("sudo ip addr add 44.128.0.1/24 dev rose0");
    let before = transmitted(&linux.guest);
    let pinged = linux.guest.shell("sudo ping -c 3 -i 0.2 -W 1 44.128.0.2");
    let after = transmitted(&linux.guest);
    linux.guest.run("sudo beacon -s ax0 'after the pings'");
    let frames =
        linux.frames_until(|frames| frames.iter().any(|frame| frame.dst == station("IDENT")));

    assert_eq!(pinged.status.code(), Some(1));
    assert_eq!(after - before, 3);
    let described: Vec<String> = frames.iter().map(described).collect();
    assert_eq!(described, ["VM1LNX-1>IDENT UI pid f0 15 octets"], "{}", linux.log());
}

#[test]
fn r7_siocrsgfacilities_fails_on_a_rose_socket() {
    let guest = Guest::reset();
    let program = guest.spawn("facilities", "sock", &["rose", "socket", "facilities"]);
    assert_eq!(program.exited(Duration::from_secs(10)), "SIOCRSGFACILITIES: ENOTTY\nclosed\n");
}

fn ui_to(linux: &GuestAndPacketd, call: &str) {
    let (sent, _, said) = bins().place_call(&[
        call,
        "--from",
        CALL,
        "--port",
        PORT,
        "--msg",
        "HELLO",
        "--client",
        &linux.client_socket,
    ]);
    assert!(sent, "{said}");
}

#[test]
fn a1_only_a_datagram_socket_connected_to_the_sender_gets_the_ui_frame_and_without_pidincl_loses_an_octet()
 {
    let mut linux = GuestAndPacketd::start(Guest::reset(), |station| station);
    let unconnected = linux.guest.spawn(
        "unconnected",
        "sock",
        &["ax25", "datagram", "VM1LNX-1", "VM1LNX-1", "recv"],
    );
    unconnected.wait_for("bound\n");
    ui_to(&linux, "VM1LNX-1");
    let connected = linux.guest.spawn(
        "connected",
        "sock",
        &["ax25", "datagram", "VM1LNX-1", "VM1LNX-1", "connect", CALL, "recv"],
    );
    connected.wait_for("connected\n");
    ui_to(&linux, "VM1LNX-1");
    let outputs = [connected.exited(Duration::from_secs(30)), unconnected.output()];

    let with_pid = linux.guest.spawn(
        "pidincl",
        "sock",
        &["ax25", "datagram", "VM1LNX-1", "VM1LNX-1", "pidincl", "connect", CALL, "recv"],
    );
    with_pid.wait_for("connected\n");
    ui_to(&linux, "VM1LNX-1");
    let with_pid = with_pid.exited(Duration::from_secs(30));

    let frames = linux.frames();
    let described: Vec<String> = frames.iter().map(described).collect();
    assert_eq!(
        (outputs, with_pid, described),
        (
            [
                "bound\nconnected\nrecvfrom 4 \"ELLO\" from K1URF\nclosed\n".to_owned(),
                "bound\n".to_owned()
            ],
            "bound\nAX25_PIDINCL set\nconnected\nrecvfrom 5 \"HELLO\" from K1URF\nclosed\n"
                .to_owned(),
            owned(&[
                "K1URF>VM1LNX-1 UI pid f0 5 octets",
                "K1URF>VM1LNX-1 UI pid f0 5 octets",
                "K1URF>VM1LNX-1 UI pid f0 5 octets",
            ])
        ),
        "{}",
        linux.log()
    );
}

pub const PEER: &str = "N0PEER";
pub const OFF_THE_AIR: &str = "N0DEAD";
pub const BEYOND_OFF_THE_AIR: &str = "2080175599";
const TOLD: Duration = Duration::from_secs(30);
const INTERRUPT: u8 = 0x23;
const UNDEFINED: u8 = 0x03;

pub fn packet(lci: u16, body: PacketBody) -> Vec<u8> {
    Packet { lci: Lci::try_from(lci).unwrap(), body }.encode()
}

#[derive(Clone, Copy)]
pub struct User<'a> {
    pub call: &'a str,
    pub address: &'a str,
}

impl User<'_> {
    fn party(self) -> Party {
        Party { address: x121(self.address), call: Some(station(self.call)), digis: vec![] }
    }
}

pub struct Call<'a> {
    pub lci: u16,
    pub calling: User<'a>,
    pub called: User<'a>,
}

pub fn call_request(Call { lci, calling, called }: Call<'_>) -> Vec<u8> {
    let facilities =
        Facilities { called: called.party(), calling: calling.party(), rand: None, failed: None };
    let body = PacketBody::CallRequest {
        dest: x121(called.address),
        src: x121(calling.address),
        facilities: facilities.encode().into(),
    };
    packet(lci, body)
}

fn call_request_without_address_facilities(lci: u16, calling: &str, called: &str) -> Vec<u8> {
    let body = PacketBody::CallRequest {
        dest: x121(called),
        src: x121(calling),
        facilities: Bytes::from_static(&[0x05, 0x00, 0x00, 0x7F, 0xC0, 0x02]),
    };
    packet(lci, body)
}

struct DataPacket<'a> {
    lci: u16,
    ns: u8,
    nr: u8,
    text: &'a str,
}

fn data(DataPacket { lci, ns, nr, text }: DataPacket<'_>) -> Vec<u8> {
    let body = PacketBody::Data {
        ns: Seq::new(ns, Mod8).unwrap(),
        nr: Seq::new(nr, Mod8).unwrap(),
        q: false,
        more: false,
        data: Bytes::copy_from_slice(text.as_bytes()),
    };
    packet(lci, body)
}

fn clear_request(lci: u16) -> Vec<u8> {
    let body = PacketBody::ClearRequest {
        cause: Cause::DteOriginated,
        diagnostic: 0,
        facilities: Bytes::new(),
    };
    packet(lci, body)
}

fn of_type(lci: u16, packet_type: u8, rest: &[u8]) -> Vec<u8> {
    let mut octets = packet(lci, PacketBody::ClearConfirmation);
    octets.pop();
    octets.push(packet_type);
    octets.extend_from_slice(rest);
    octets
}

pub fn restart_request() -> Vec<u8> {
    packet(0, PacketBody::RestartRequest { cause: RestartCause::DteOriginated, diagnostic: 0 })
}

pub struct GuestAndPeer {
    pub guest: Guest,
    pub runtime: Runtime,
    pub peer: Peer,
    pub modem: Address,
    _ipmodemd: ChildGuard,
    _dir: LogDir,
}

impl GuestAndPeer {
    pub fn restarted() -> Self {
        let guest = Guest::reset();
        guest.run(&format!("sudo rsparms -nodes add {ADDRESS} ax0 {CALL}"));
        let dir = log_dir();
        let (ipmodemd, modem) = axudp(&bins(), &dir);
        let runtime = Runtime::new().unwrap();
        let peer = runtime.block_on(async {
            let mut peer = Peer::attach(&modem, PORT, CALL, NEIGHBOR).await;
            peer.link().await;
            peer.send(&restart_request()).await;
            peer.heard().await;
            peer
        });
        Self { guest, runtime, peer, modem, _ipmodemd: ipmodemd, _dir: dir }
    }

    fn calls(&mut self, lci: u16, called: &str) {
        let Self { runtime, peer, .. } = self;
        runtime.block_on(async {
            let calling = User { call: "K1URF-5", address: ADDRESS };
            let called = User { call: called, address: GUEST_ADDRESS };
            peer.send(&call_request(Call { lci, calling, called })).await;
            peer.heard().await;
        });
    }

    fn kernel_log(&self) -> String {
        self.guest.run("sudo dmesg --notime | grep '^ROSE:' || true")
    }
}

pub struct PacketdAndPeer {
    pub client_socket: String,
    pub runtime: Runtime,
    pub peer: Peer,
    pub ether: Ether,
    _packetd: Packetd,
    _dir: LogDir,
}

pub fn vhf_route(address: &str, neighbor: &str) -> String {
    format!("route \"{address}\" via=\"{neighbor}\" port=\"vhf\"")
}

impl PacketdAndPeer {
    fn restarted() -> Self {
        Self::restarted_as(|station| {
            station.port("vhf", "2m").rose(ADDRESS, &vhf_route(GUEST_ADDRESS, PEER))
        })
    }

    pub fn restarted_as(configured: impl FnOnce(Station) -> Station) -> Self {
        let mut switched = Self::linked(configured);
        let Self { runtime, peer, .. } = &mut switched;
        runtime.block_on(peer.send(&packet(0, PacketBody::RestartConfirmation)));
        switched
    }

    pub fn linked(configured: impl FnOnce(Station) -> Station) -> Self {
        let dir = log_dir();
        let bins = bins();
        let ether = Ether::start(&bins, &dir, &["2m"]);
        let station = Station::new(CALL, &ether.at).block("rose {\n}\n");
        let config = configured(station);
        let packetd = Packetd::start(&bins, &dir, "k1urf", &config);
        let runtime = Runtime::new().unwrap();
        let peer = runtime.block_on(async {
            let mut peer = Peer::attach(&ether.at, "2m", PEER, CALL).await;
            peer.linked().await;
            peer.heard().await;
            peer
        });
        Self {
            client_socket: packetd.client.url(),
            runtime,
            peer,
            ether,
            _packetd: packetd,
            _dir: dir,
        }
    }

    fn listening(&self, call: &str) -> tokio::task::JoinHandle<Taken<Rose>> {
        let listener =
            self.runtime.block_on(listening(&self.client_socket, rose_listen(call, ADDRESS)));
        self.runtime.spawn(listener.accept())
    }

    fn calls(&mut self, lci: u16, called: &str) {
        let Self { runtime, peer, .. } = self;
        runtime.block_on(async {
            let calling = User { call: "N0PEER-5", address: GUEST_ADDRESS };
            let called = User { call: called, address: ADDRESS };
            peer.send(&call_request(Call { lci, calling, called })).await;
            peer.heard().await;
        });
    }
}

#[test]
fn r5_linux_does_not_confirm_an_interrupt_and_packetd_confirms_it_and_gives_its_data_to_the_client()
{
    let mut linux = GuestAndPeer::restarted();
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["rose", "listen", GUEST_ADDRESS, "VM1LNX-5", "drain"],
    );
    listener.wait_for("listening\n");
    linux.calls(1, "VM1LNX-5");
    let GuestAndPeer { runtime, peer, .. } = &mut linux;
    runtime.block_on(async {
        peer.send(&of_type(1, INTERRUPT, b"U")).await;
        peer.send(&data(DataPacket { lci: 1, ns: 0, nr: 0, text: "after the interrupt\r" })).await;
        peer.heard().await;
    });
    listener.wait_for("after the interrupt");
    assert_eq!(
        (linux.peer.exchange.clone(), listener.stop(), linux.kernel_log()),
        (
            owned(&[
                "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
                "VM1LNX-1>K1URF restart confirmation",
                "K1URF>VM1LNX-1 call request 1: K1URF-5 at 2080175502 to VM1LNX-5 at 2080175501",
                "VM1LNX-1>K1URF call accepted 1",
                "K1URF>VM1LNX-1 interrupt 1 1 octets",
                "K1URF>VM1LNX-1 data 1 s0 r0 20 octets",
                "VM1LNX-1>K1URF RR 1 r1",
            ]),
            "listening\naccepted from K1URF-5 at 2080175502\nread 20 \"after the interrupt\\r\"\n"
                .to_owned(),
            "ROSE: unknown FD in state 3\n".to_owned()
        )
    );

    let mut packetd = PacketdAndPeer::restarted();
    let server = packetd.listening("K1URF-9");
    packetd.calls(1, "K1URF-9");
    let PacketdAndPeer { runtime, peer, .. } = &mut packetd;
    let told = runtime.block_on(async {
        peer.send(&of_type(1, INTERRUPT, b"U")).await;
        peer.heard().await;
        peer.send(&data(DataPacket { lci: 1, ns: 0, nr: 0, text: "after the interrupt\r" })).await;
        peer.heard().await;
        peer.send(&clear_request(1)).await;
        peer.heard().await;
        told(server.await.unwrap()).await
    });
    assert_eq!(
        (packetd.peer.exchange.clone(), told),
        (
            owned(&[
                "K1URF>N0PEER restart request: DTE originated, diagnostic 0",
                "N0PEER>K1URF restart confirmation",
                "N0PEER>K1URF call request 1: N0PEER-5 at 2080175501 to K1URF-9 at 2080175502",
                "K1URF>N0PEER call accepted 1",
                "N0PEER>K1URF interrupt 1 1 octets",
                "K1URF>N0PEER interrupt confirmation 1",
                "N0PEER>K1URF data 1 s0 r0 20 octets",
                "K1URF>N0PEER RR 1 r1",
                "N0PEER>K1URF clear request 1: DTE originated, diagnostic 0",
                "K1URF>N0PEER clear confirmation 1",
            ]),
            owned(&[
                "interrupt \"U\"",
                "packet \"after the interrupt\\r\"",
                "closed: cleared, cause 0 diagnostic 0",
            ])
        )
    );
}

async fn abort_once_the_line_is_acknowledged(call: Taken<Rose>) {
    while call.circuit.status().await.unwrap().figures.sequence.acknowledged != 1 {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    call.circuit.abort(None).await;
}

fn interrupts_and_then_writes(
    linux: &mut GuestAndPacketd,
    end: impl AsyncFnOnce(Taken<Rose>),
) -> (String, String, Vec<String>) {
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["rose", "listen", GUEST_ADDRESS, "VM1LNX-5", "drain"],
    );
    listener.wait_for("listening\n");
    let told = linux.within("packetd's call", async {
        let call = rose_call(&linux.client_socket, "K1URF-5", "VM1LNX-5").await;
        let data = InterruptData::new(Bytes::from_static(b"U")).unwrap();
        let told = call.circuit.writer().interrupt(data).await;
        call.say("after the interrupt").await;
        end(call).await;
        format!("{told:?}")
    });
    let read = listener.exited(Duration::from_secs(30));
    let frames = linux.frames();
    (told, read, rose(&between(&frames, ON_THE_LINK)))
}

fn assert_the_interrupt_is_refused_and_only_the_data_is_sent(mut linux: GuestAndPacketd) {
    assert_eq!(
        interrupts_and_then_writes(&mut linux, Taken::hang_up),
        (
            "Ok(Err(NoInterrupts))".to_owned(),
            "listening\naccepted from K1URF-5 at 2080175502\nread 20 \"after the interrupt\\r\"\nread: ENOTCONN\nclosed\n"
                .to_owned(),
            owned(&[
                "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
                "VM1LNX-1>K1URF restart confirmation",
                "K1URF>VM1LNX-1 call request 50: K1URF-5 at 2080175502 to VM1LNX-5 at 2080175501",
                "VM1LNX-1>K1URF call accepted 50",
                "K1URF>VM1LNX-1 data 50 s0 r0 20 octets",
                "VM1LNX-1>K1URF RR 50 r1",
                "K1URF>VM1LNX-1 clear request 50: DTE originated, diagnostic 0",
                "VM1LNX-1>K1URF clear confirmation 50",
            ])
        ),
        "{}",
        linux.log()
    );
}

#[test]
fn r5_with_nointerrupts_on_the_neighbor_packetd_refuses_an_interrupt_and_sends_none() {
    assert_the_interrupt_is_refused_and_only_the_data_is_sent(routed(&["nointerrupts"]));
}

#[test]
fn r5_with_nointerrupts_on_a_prefix_alone_packetd_refuses_an_interrupt_and_sends_none() {
    let prefix = "prefix \"2080\" { options { nointerrupts; }; }";
    let linux = routed_with(Guest::reset(), &[], &[prefix]);
    assert_the_interrupt_is_refused_and_only_the_data_is_sent(linux);
}

#[test]
fn r5_without_nointerrupts_packetd_sends_an_interrupt_that_linux_does_not_confirm() {
    let mut linux = routed(&without("nointerrupts"));
    assert_eq!(
        interrupts_and_then_writes(&mut linux, abort_once_the_line_is_acknowledged),
        (
            "Ok(Ok(()))".to_owned(),
            "listening\naccepted from K1URF-5 at 2080175502\nread 20 \"after the interrupt\\r\"\nread: ENOTCONN\nclosed\n"
                .to_owned(),
            owned(&[
                "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
                "VM1LNX-1>K1URF restart confirmation",
                "K1URF>VM1LNX-1 call request 50: K1URF-5 at 2080175502 to VM1LNX-5 at 2080175501",
                "VM1LNX-1>K1URF call accepted 50",
                "K1URF>VM1LNX-1 interrupt 50 1 octets",
                "K1URF>VM1LNX-1 data 50 s0 r0 20 octets",
                "VM1LNX-1>K1URF RR 50 r1",
                "K1URF>VM1LNX-1 clear request 50: DTE originated, diagnostic 0",
                "VM1LNX-1>K1URF clear confirmation 50",
            ])
        ),
        "{}",
        linux.log()
    );
}

#[test]
fn r8_linux_answers_no_clear_on_a_channel_with_no_call_and_packetd_answers_as_table_c3_has_it() {
    let mut linux = GuestAndPeer::restarted();
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["rose", "listen", GUEST_ADDRESS, "VM1LNX-5", "drain"],
    );
    listener.wait_for("listening\n");
    let GuestAndPeer { runtime, peer, .. } = &mut linux;
    runtime.block_on(async {
        peer.send(&clear_request(5)).await;
        peer.send(&packet(6, PacketBody::ClearConfirmation)).await;
        peer.send(&data(DataPacket { lci: 7, ns: 0, nr: 0, text: "on no call\r" })).await;
        peer.heard().await;
    });
    linux.calls(1, "VM1LNX-5");
    assert_eq!(
        linux.peer.exchange,
        [
            "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF restart confirmation",
            "K1URF>VM1LNX-1 clear request 5: DTE originated, diagnostic 0",
            "K1URF>VM1LNX-1 clear confirmation 6",
            "K1URF>VM1LNX-1 data 7 s0 r0 11 octets",
            "VM1LNX-1>K1URF clear request 7: local procedure error, diagnostic 36",
            "K1URF>VM1LNX-1 call request 1: K1URF-5 at 2080175502 to VM1LNX-5 at 2080175501",
            "VM1LNX-1>K1URF call accepted 1",
        ]
    );

    let mut packetd = PacketdAndPeer::restarted();
    let _server = packetd.listening("K1URF-9");
    let PacketdAndPeer { runtime, peer, .. } = &mut packetd;
    runtime.block_on(async {
        peer.send(&clear_request(5)).await;
        peer.heard().await;
        peer.send(&packet(6, PacketBody::ClearConfirmation)).await;
        peer.heard().await;
        peer.send(&data(DataPacket { lci: 7, ns: 0, nr: 0, text: "on no call\r" })).await;
        peer.heard().await;
    });
    packetd.calls(1, "K1URF-9");
    assert_eq!(
        packetd.peer.exchange,
        [
            "K1URF>N0PEER restart request: DTE originated, diagnostic 0",
            "N0PEER>K1URF restart confirmation",
            "N0PEER>K1URF clear request 5: DTE originated, diagnostic 0",
            "K1URF>N0PEER clear confirmation 5",
            "N0PEER>K1URF clear confirmation 6",
            "K1URF>N0PEER clear request 6: local procedure error, diagnostic 20",
            "N0PEER>K1URF data 7 s0 r0 11 octets",
            "K1URF>N0PEER clear request 7: local procedure error, diagnostic 20",
            "N0PEER>K1URF call request 1: N0PEER-5 at 2080175501 to K1URF-9 at 2080175502",
            "K1URF>N0PEER call accepted 1",
        ]
    );
}

#[test]
fn r9_a_call_request_on_a_channel_with_a_call_replaces_the_call_in_linux_and_clears_it_in_packetd()
{
    let mut linux = GuestAndPeer::restarted();
    let first = linux.guest.spawn(
        "first",
        "sock",
        &["rose", "listen", GUEST_ADDRESS, "VM1LNX-5", "drain", "cause"],
    );
    first.wait_for("listening\n");
    let second = linux.guest.spawn(
        "second",
        "sock",
        &["rose", "listen", GUEST_ADDRESS, "VM1LNX-7", "drain"],
    );
    second.wait_for("listening\n");
    linux.calls(1, "VM1LNX-5");
    linux.calls(1, "VM1LNX-7");
    let first = first.exited(Duration::from_secs(30));
    assert_eq!(
        (linux.peer.exchange.clone(), first, second.stop()),
        (
            owned(&[
                "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
                "VM1LNX-1>K1URF restart confirmation",
                "K1URF>VM1LNX-1 call request 1: K1URF-5 at 2080175502 to VM1LNX-5 at 2080175501",
                "VM1LNX-1>K1URF call accepted 1",
                "K1URF>VM1LNX-1 call request 1: K1URF-5 at 2080175502 to VM1LNX-7 at 2080175501",
                "VM1LNX-1>K1URF call accepted 1",
            ]),
            "listening\naccepted from K1URF-5 at 2080175502\nread: ENOTCONN\ncause 05 diagnostic 00\nclosed\n"
                .to_owned(),
            "listening\naccepted from K1URF-5 at 2080175502\n".to_owned()
        )
    );

    let mut packetd = PacketdAndPeer::restarted();
    let first = packetd.listening("K1URF-9");
    let second = packetd.listening("K1URF-8");
    packetd.calls(1, "K1URF-9");
    packetd.calls(1, "K1URF-8");
    let PacketdAndPeer { runtime, peer, .. } = &mut packetd;
    let told = runtime.block_on(async {
        peer.send(&packet(1, PacketBody::ClearConfirmation)).await;
        told(first.await.unwrap()).await
    });
    assert_eq!(
        (packetd.peer.exchange.clone(), told, second.is_finished()),
        (
            owned(&[
                "K1URF>N0PEER restart request: DTE originated, diagnostic 0",
                "N0PEER>K1URF restart confirmation",
                "N0PEER>K1URF call request 1: N0PEER-5 at 2080175501 to K1URF-9 at 2080175502",
                "K1URF>N0PEER call accepted 1",
                "N0PEER>K1URF call request 1: N0PEER-5 at 2080175501 to K1URF-8 at 2080175502",
                "K1URF>N0PEER clear request 1: local procedure error, diagnostic 23",
                "N0PEER>K1URF clear confirmation 1",
            ]),
            owned(&["closed: cleared, cause 17 diagnostic 23"]),
            false
        )
    );
}

#[test]
fn r10_for_a_p_r_that_acknowledges_nothing_linux_resets_with_diagnostic_0_and_packetd_with_2() {
    let mut linux = GuestAndPeer::restarted();
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["rose", "listen", GUEST_ADDRESS, "VM1LNX-5", "drain"],
    );
    listener.wait_for("listening\n");
    linux.calls(1, "VM1LNX-5");
    let GuestAndPeer { runtime, peer, .. } = &mut linux;
    runtime.block_on(async {
        peer.send(&data(DataPacket { lci: 1, ns: 0, nr: 1, text: "acknowledging nothing\r" }))
            .await;
        peer.heard().await;
    });
    assert_eq!(
        (linux.peer.exchange.clone(), listener.stop()),
        (
            owned(&[
                "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
                "VM1LNX-1>K1URF restart confirmation",
                "K1URF>VM1LNX-1 call request 1: K1URF-5 at 2080175502 to VM1LNX-5 at 2080175501",
                "VM1LNX-1>K1URF call accepted 1",
                "K1URF>VM1LNX-1 data 1 s0 r1 22 octets",
                "VM1LNX-1>K1URF reset request 1: DTE originated, diagnostic 0",
            ]),
            "listening\naccepted from K1URF-5 at 2080175502\n".to_owned()
        )
    );

    let mut packetd = PacketdAndPeer::restarted();
    let server = packetd.listening("K1URF-9");
    packetd.calls(1, "K1URF-9");
    let PacketdAndPeer { runtime, peer, .. } = &mut packetd;
    let told = runtime.block_on(async {
        peer.send(&data(DataPacket { lci: 1, ns: 0, nr: 1, text: "acknowledging nothing\r" }))
            .await;
        peer.heard().await;
        peer.send(&packet(1, PacketBody::ResetConfirmation)).await;
        peer.send(&clear_request(1)).await;
        peer.heard().await;
        told(server.await.unwrap()).await
    });
    assert_eq!(
        (packetd.peer.exchange.clone(), told),
        (
            owned(&[
                "K1URF>N0PEER restart request: DTE originated, diagnostic 0",
                "N0PEER>K1URF restart confirmation",
                "N0PEER>K1URF call request 1: N0PEER-5 at 2080175501 to K1URF-9 at 2080175502",
                "K1URF>N0PEER call accepted 1",
                "N0PEER>K1URF data 1 s0 r1 22 octets",
                "K1URF>N0PEER reset request 1: local procedure error, diagnostic 2",
                "N0PEER>K1URF reset confirmation 1",
                "N0PEER>K1URF clear request 1: DTE originated, diagnostic 0",
                "K1URF>N0PEER clear confirmation 1",
            ]),
            owned(&["reset, cause 3 diagnostic 2", "closed: cleared, cause 0 diagnostic 0"])
        )
    );
}

#[test]
fn r11_linux_ignores_a_packet_of_an_undefined_type_and_packetd_resets_the_call_with_diagnostic_33()
{
    let mut linux = GuestAndPeer::restarted();
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["rose", "listen", GUEST_ADDRESS, "VM1LNX-5", "drain"],
    );
    listener.wait_for("listening\n");
    linux.calls(1, "VM1LNX-5");
    let GuestAndPeer { runtime, peer, .. } = &mut linux;
    runtime.block_on(async {
        peer.send(&of_type(1, UNDEFINED, &[])).await;
        peer.send(&data(DataPacket { lci: 1, ns: 0, nr: 0, text: "after the undefined packet\r" }))
            .await;
        peer.heard().await;
    });
    listener.wait_for("after the undefined packet");
    assert_eq!(
        (linux.peer.exchange.clone(), listener.stop(), linux.kernel_log()),
        (
            owned(&[
                "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
                "VM1LNX-1>K1URF restart confirmation",
                "K1URF>VM1LNX-1 call request 1: K1URF-5 at 2080175502 to VM1LNX-5 at 2080175501",
                "VM1LNX-1>K1URF call accepted 1",
                "K1URF>VM1LNX-1 unparsed [10, 01, 03]",
                "K1URF>VM1LNX-1 data 1 s0 r0 27 octets",
                "VM1LNX-1>K1URF RR 1 r1",
            ]),
            "listening\naccepted from K1URF-5 at 2080175502\nread 27 \"after the undefined packet\\r\"\n"
                .to_owned(),
            "ROSE: unknown FD in state 3\n".to_owned()
        )
    );

    let mut packetd = PacketdAndPeer::restarted();
    let server = packetd.listening("K1URF-9");
    packetd.calls(1, "K1URF-9");
    let PacketdAndPeer { runtime, peer, .. } = &mut packetd;
    let told = runtime.block_on(async {
        peer.send(&of_type(1, UNDEFINED, &[])).await;
        peer.heard().await;
        peer.send(&packet(1, PacketBody::ResetConfirmation)).await;
        peer.send(&data(DataPacket { lci: 1, ns: 0, nr: 0, text: "after the undefined packet\r" }))
            .await;
        peer.heard().await;
        peer.send(&clear_request(1)).await;
        peer.heard().await;
        told(server.await.unwrap()).await
    });
    assert_eq!(
        (packetd.peer.exchange.clone(), told),
        (
            owned(&[
                "K1URF>N0PEER restart request: DTE originated, diagnostic 0",
                "N0PEER>K1URF restart confirmation",
                "N0PEER>K1URF call request 1: N0PEER-5 at 2080175501 to K1URF-9 at 2080175502",
                "K1URF>N0PEER call accepted 1",
                "N0PEER>K1URF unparsed [10, 01, 03]",
                "K1URF>N0PEER reset request 1: local procedure error, diagnostic 33",
                "N0PEER>K1URF reset confirmation 1",
                "N0PEER>K1URF data 1 s0 r0 27 octets",
                "K1URF>N0PEER RR 1 r1",
                "N0PEER>K1URF clear request 1: DTE originated, diagnostic 0",
                "K1URF>N0PEER clear confirmation 1",
            ]),
            owned(&[
                "reset, cause 3 diagnostic 33",
                "packet \"after the undefined packet\\r\"",
                "closed: cleared, cause 0 diagnostic 0",
            ])
        )
    );
}

#[test]
fn r12_after_a_reset_linux_sends_again_the_data_packet_that_was_not_acknowledged() {
    let mut linux = GuestAndPeer::restarted();
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["rose", "listen", GUEST_ADDRESS, "VM1LNX-5", "write", "held back\\r", "drain"],
    );
    listener.wait_for("listening\n");
    linux.calls(1, "VM1LNX-5");
    let GuestAndPeer { runtime, peer, .. } = &mut linux;
    runtime.block_on(async {
        peer.heard().await;
        peer.send(&data(DataPacket { lci: 1, ns: 0, nr: 2, text: "acknowledging too much\r" }))
            .await;
        peer.heard().await;
        peer.send(&packet(1, PacketBody::ResetConfirmation)).await;
        peer.heard().await;
    });
    assert_eq!(
        (linux.peer.exchange.clone(), listener.stop()),
        (
            owned(&[
                "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
                "VM1LNX-1>K1URF restart confirmation",
                "K1URF>VM1LNX-1 call request 1: K1URF-5 at 2080175502 to VM1LNX-5 at 2080175501",
                "VM1LNX-1>K1URF call accepted 1",
                "VM1LNX-1>K1URF data 1 s0 r0 10 octets",
                "K1URF>VM1LNX-1 data 1 s0 r2 23 octets",
                "VM1LNX-1>K1URF reset request 1: DTE originated, diagnostic 0",
                "K1URF>VM1LNX-1 reset confirmation 1",
                "VM1LNX-1>K1URF data 1 s0 r0 10 octets",
            ]),
            "listening\naccepted from K1URF-5 at 2080175502\nwrote 10\n".to_owned()
        )
    );
}

#[test]
fn r13_linux_clears_a_call_without_address_facilities_with_05_120_and_packetd_with_03_76() {
    let mut linux = GuestAndPeer::restarted();
    let GuestAndPeer { runtime, peer, .. } = &mut linux;
    let cleared = runtime.block_on(async {
        peer.send(&call_request_without_address_facilities(1, ADDRESS, GUEST_ADDRESS)).await;
        peer.heard().await
    });
    assert_eq!(cleared, [0x10, 0x01, 0x13, 0x05, 0x78]);

    let mut packetd = PacketdAndPeer::restarted();
    let PacketdAndPeer { runtime, peer, .. } = &mut packetd;
    let cleared = runtime.block_on(async {
        peer.send(&call_request_without_address_facilities(1, GUEST_ADDRESS, ADDRESS)).await;
        peer.heard().await
    });
    assert_eq!(
        cleared,
        [
            0x10, 0x01, 0x13, 0x03, 0x4C, 0x00, 0x13, 0x00, 0x00, 0xED, 0x07, 0x96, 0x62, 0xAA,
            0xA4, 0x8C, 0x40, 0x60, 0xEE, 0x06, 0x0A, 0x20, 0x80, 0x17, 0x55, 0x02,
        ]
    );
}

#[test]
fn r13_linux_clears_a_call_toward_a_neighbor_off_the_air_with_0d_0_and_packetd_with_09_0() {
    let mut linux = GuestAndPeer::restarted();
    linux.guest.run(&format!("sudo rsparms -nodes add {BEYOND_OFF_THE_AIR} ax0 {OFF_THE_AIR}"));
    let routes = linux.guest.run("cat /proc/net/rose_nodes /proc/net/rose_neigh");
    assert!(routes.contains("\n2080175599 0010 1 00003\n"), "{routes}");
    assert!(routes.contains("\n00003 N0DEAD-0  ax0      1   0  DTE      no "), "{routes}");
    let GuestAndPeer { runtime, peer, .. } = &mut linux;
    let cleared = runtime.block_on(async {
        let calling = User { call: "K1URF-5", address: ADDRESS };
        let called = User { call: "N0DEAD-5", address: BEYOND_OFF_THE_AIR };
        peer.send(&call_request(Call { lci: 1, calling, called })).await;
        peer.heard().await
    });
    assert_eq!(cleared, [0x10, 0x01, 0x13, 0x0D, 0x00]);

    let mut packetd = PacketdAndPeer::restarted_as(|station| {
        let routes = [vhf_route(GUEST_ADDRESS, PEER), vhf_route(BEYOND_OFF_THE_AIR, OFF_THE_AIR)];
        station
            .port_with("vhf", "2m", "n2 1")
            .block(&format!("peers {{\n    \"{OFF_THE_AIR}\" \"v20\"\n}}\n"))
            .rose(ADDRESS, &routes.join("\n"))
    });
    let PacketdAndPeer { runtime, peer, .. } = &mut packetd;
    let cleared = runtime.block_on(async {
        let calling = User { call: "N0PEER-5", address: GUEST_ADDRESS };
        let called = User { call: "N0DEAD-5", address: BEYOND_OFF_THE_AIR };
        peer.send(&call_request(Call { lci: 1, calling, called })).await;
        peer.heard().await
    });
    assert_eq!(
        cleared,
        [
            0x10, 0x01, 0x13, 0x09, 0x00, 0x00, 0x13, 0x00, 0x00, 0xED, 0x07, 0x96, 0x62, 0xAA,
            0xA4, 0x8C, 0x40, 0x60, 0xEE, 0x06, 0x0A, 0x20, 0x80, 0x17, 0x55, 0x02,
        ]
    );
}

const CALL_REQUEST_FACILITIES: usize = 14;

fn digi(ssid_octet: u8) -> [u8; 7] {
    [0x88, 0x92, 0x8E, 0x92, 0x40, 0x40, ssid_octet]
}

fn address_facilities() -> Vec<u8> {
    let called = [0xC9, 0x11, 0x20, 0x47, 0x00, 0x11, 0x0A, 0x20, 0x80, 0x17, 0x55, 0x02];
    let calling = [0xCB, 0x12, 0x22, 0x47, 0x00, 0x11, 0x0A, 0x20, 0x80, 0x17, 0x55, 0x01];
    [&[0x00, 0x0F][..], &called, b"K1URF-9", &calling, b"VM1LNX-6"].concat()
}

fn guest_calls_through(
    linux: &mut GuestAndPacketd,
    calling_digis: &[&str],
    called_digis: &[&str],
) -> (String, Vec<Frame>) {
    let mut args = vec!["rose", "call", GUEST_ADDRESS, "VM1LNX-6"];
    args.extend(calling_digis.iter().flat_map(|digi| ["via", *digi]));
    args.extend([ADDRESS, "K1URF-9"]);
    args.extend(called_digis.iter().flat_map(|digi| ["via", *digi]));
    let caller = linux.guest.spawn("caller", "sock", &args);
    let output = caller.exited(Duration::from_secs(60));
    (output, linux.frames())
}

fn assert_digipeater_facilities(frames: &[Frame], length: u8, digipeaters: &[&[u8]]) {
    let from_guest = rose_octets(&sent(frames, FROM_THE_GUEST));
    let facilities = &from_guest[1][CALL_REQUEST_FACILITIES..];
    let after_the_random_number = [&digipeaters.concat()[..], &address_facilities()].concat();
    assert_eq!(facilities[..4], [length, 0x00, 0x00, 0x7F]);
    assert_eq!(facilities[6..], after_the_random_number);
}

fn assert_refused_for_its_facilities(linux: &GuestAndPacketd, output: &str, frames: &[Frame]) {
    assert_eq!(output, "connect: ECONNREFUSED\n", "{}", linux.log());
    assert_eq!(
        rose_octets(&sent(frames, FROM_PACKETD))[1..],
        [[
            0x10, 0x01, 0x13, 0x03, 0x4C, 0x00, 0x13, 0x00, 0x00, 0xED, 0x07, 0x96, 0x62, 0xAA,
            0xA4, 0x8C, 0x40, 0x60, 0xEE, 0x06, 0x0A, 0x20, 0x80, 0x17, 0x55, 0x02,
        ]],
        "{}",
        linux.log()
    );
}

fn with_eleven_digits_in_each_address(mut call_request: Vec<u8>) -> Vec<u8> {
    call_request[3] = 0xBB;
    call_request
}

fn ending_after_its_addresses(mut call_request: Vec<u8>) -> Vec<u8> {
    call_request.truncate(14);
    call_request
}

#[test]
fn r19_linux_ignores_a_call_request_it_cannot_read_and_packetd_clears_the_call() {
    let mut linux = GuestAndPeer::restarted();
    let GuestAndPeer { runtime, peer, .. } = &mut linux;
    let asked = |lci| call_request_without_address_facilities(lci, ADDRESS, GUEST_ADDRESS);
    let cleared = runtime.block_on(async {
        peer.send(&with_eleven_digits_in_each_address(asked(1))).await;
        peer.send(&ending_after_its_addresses(asked(2))).await;
        peer.send(&asked(3)).await;
        peer.heard().await
    });
    assert_eq!(cleared, [0x10, 0x03, 0x13, 0x05, 0x78]);

    let mut packetd = PacketdAndPeer::restarted();
    let PacketdAndPeer { runtime, peer, .. } = &mut packetd;
    let asked = |lci| call_request_without_address_facilities(lci, GUEST_ADDRESS, ADDRESS);
    let (lengths, short) = runtime.block_on(async {
        peer.send(&with_eleven_digits_in_each_address(asked(1))).await;
        let lengths = peer.heard().await;
        peer.send(&ending_after_its_addresses(asked(2))).await;
        (lengths, peer.heard().await)
    });
    assert_eq!(lengths[..5], [0x10, 0x01, 0x13, 0x13, 0x43]);
    assert_eq!(short[..5], [0x10, 0x02, 0x13, 0x03, 0x4C]);
}

#[test]
fn r14_linux_counts_two_calling_and_four_called_digipeaters_and_writes_five_and_packetd_refuses() {
    let mut linux = routed(&LINUX_OPTIONS);
    let _server = listen(&linux);
    let (output, frames) = guest_calls_through(
        &mut linux,
        &["DIGI-1", "DIGI-2"],
        &["DIGI-3", "DIGI-4", "DIGI-5", "DIGI-6"],
    );
    assert_digipeater_facilities(
        &frames,
        0x65,
        &[
            &[0xEF, 0x2A],
            &digi(0x82),
            &digi(0x84),
            &digi(0x06),
            &digi(0x08),
            &digi(0x0A),
            &[0xEB, 0x07],
            &digi(0x02),
            &[0xE9, 0x07],
            &digi(0x06),
        ],
    );
    assert_refused_for_its_facilities(&linux, &output, &frames);
}

#[test]
fn r14_linux_counts_six_called_digipeaters_and_writes_five_and_packetd_refuses() {
    let mut linux = routed(&LINUX_OPTIONS);
    let _server = listen(&linux);
    let (output, frames) = guest_calls_through(
        &mut linux,
        &[],
        &["DIGI-1", "DIGI-2", "DIGI-3", "DIGI-4", "DIGI-5", "DIGI-6"],
    );
    assert_digipeater_facilities(
        &frames,
        0x5C,
        &[
            &[0xEF, 0x2A],
            &digi(0x02),
            &digi(0x04),
            &digi(0x06),
            &digi(0x08),
            &digi(0x0A),
            &[0xE9, 0x07],
            &digi(0x02),
        ],
    );
    assert_refused_for_its_facilities(&linux, &output, &frames);
}

#[test]
fn r14_with_five_digipeaters_the_count_and_the_addresses_agree_and_packetd_offers_the_call() {
    let mut linux = routed(&LINUX_OPTIONS);
    let server = listen(&linux);
    let (output, frames) =
        guest_calls_through(&mut linux, &["DIGI-1", "DIGI-2"], &["DIGI-3", "DIGI-4", "DIGI-5"]);
    assert_digipeater_facilities(
        &frames,
        0x65,
        &[
            &[0xEF, 0x23],
            &digi(0x82),
            &digi(0x84),
            &digi(0x06),
            &digi(0x08),
            &digi(0x0A),
            &[0xEB, 0x07],
            &digi(0x02),
            &[0xE9, 0x07],
            &digi(0x06),
        ],
    );
    assert_eq!(output, "connected\nclosed\n", "{}", linux.log());
    assert_eq!(linux.within("packetd's listener", server).unwrap(), "closed");
    assert_eq!(
        rose(&between(&frames, ON_THE_LINK)),
        [
            "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF restart confirmation",
            "VM1LNX-1>K1URF call request 1: VM1LNX-6 at 2080175501 to K1URF-9 at 2080175502",
            "K1URF>VM1LNX-1 call accepted 1",
            "VM1LNX-1>K1URF clear request 1: DTE originated, diagnostic 0",
            "K1URF>VM1LNX-1 clear confirmation 1",
        ],
        "{}",
        linux.log()
    );
}
