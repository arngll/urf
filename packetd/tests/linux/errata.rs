// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use urf::packet::Received;
use urf::types::ax25::Frame;
use urf::wire::calls::Rose;

use crate::frames::{described, every, information, reassembled, rose};
use crate::rose::{ADDRESS, GUEST_ADDRESS, LINUX, NEIGHBOR, rose_call, routed, routed_from};
use crate::station::{CALL, Linux, PORT, Station};
use crate::support::{Listening, Taken, bins, listening, rose_listen, station};
use crate::vm::Guest;

#[derive(Debug, PartialEq, Eq)]
struct Seen {
    guest: String,
    packetd: String,
    fields: Vec<String>,
    packets: Vec<String>,
}

fn without(option: &str) -> Vec<&'static str> {
    LINUX.into_iter().filter(|named| *named != option).collect()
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
            Received::Packet(data) => break format!("a packet of {} octets", data.len()),
            Received::Reset(_) => break "a reset".to_owned(),
            Received::Closed(_) => return "closed".to_owned(),
            Received::Qualified(_) | Received::Lost(_) | Received::Dropped(_) => {}
        }
    };
    taken.hang_up().await;
    what
}

async fn answered(listener: Listening<Rose>) -> String {
    first_delivery(listener.accept().await).await
}

fn listen(linux: &Linux) -> tokio::task::JoinHandle<String> {
    let listener =
        linux.runtime.block_on(listening(&linux.sessions, rose_listen("K1URF-9", ADDRESS)));
    linux.runtime.spawn(answered(listener))
}

fn call_args<'a>(actions: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["rose", "call", GUEST_ADDRESS, "VM1LNX-6", ADDRESS, "K1URF-9"];
    args.extend(actions);
    args
}

fn guest_calls_and_writes(linux: &Linux, actions: &[&str]) -> (String, String) {
    let server = listen(linux);
    let caller = linux.guest.spawn("caller", "sock", &call_args(actions));
    let output = caller.exited(Duration::from_secs(60));
    let delivered = linux.within("packetd's listener", server).unwrap();
    (output, delivered)
}

fn packetd_calls_and_guest_writes(linux: &Linux, length: &str) -> (String, String) {
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["rose", "listen", GUEST_ADDRESS, "VM1LNX-5", "fill", length, "drain"],
    );
    listener.wait_for("listening\n");
    let delivered = linux.within("packetd's call", async {
        first_delivery(rose_call(&linux.sessions, "K1URF-5", "VM1LNX-5").await).await
    });
    (listener.exited(Duration::from_secs(30)), delivered)
}

fn packetd_sends(options: &[&str]) -> (Linux, String, String) {
    let linux = routed(options);
    let listener = linux.guest.spawn(
        "listener",
        "sock",
        &["rose", "listen", GUEST_ADDRESS, "VM1LNX-5", "drain"],
    );
    listener.wait_for("listening\n");
    let sent = linux.within("packetd's call", async {
        let call = rose_call(&linux.sessions, "K1URF-5", "VM1LNX-5").await;
        let largest = call.circuit.writer().largest_packet();
        let sent = call.circuit.send(Bytes::from(digits(263))).await;
        call.hang_up().await;
        format!("largest packet {largest}, {sent:?}")
    });
    let output = listener.exited(Duration::from_secs(30));
    (linux, sent, output)
}

fn sent_again(frames: &[Frame], times: usize) -> bool {
    let sent = information(frames, NEIGHBOR, CALL);
    sent.iter().filter(|field| *field == "pid 01 260 octets").count() > times
}

#[test]
#[ignore = "needs the Linux VM: tools/interop.sh"]
fn r1_without_long_info_fields_packetd_refuses_the_260_octet_i_frame_and_linux_sends_it_for_ever() {
    let guest = Guest::reset();
    guest.run(
        "echo 1000 | sudo tee /proc/sys/net/ax25/ax0/t1_timeout >/dev/null && \
         echo 3 | sudo tee /proc/sys/net/ax25/ax0/maximum_retry_count >/dev/null",
    );
    let mut linux = routed_from(guest, &without("long-info-fields"));
    let _server = listen(&linux);
    let caller = linux.guest.spawn("caller", "sock", &call_args(&["fill", "257", "drain"]));
    let frames = linux.frames_until(|frames| sent_again(frames, 5));

    let every = every(&frames, CALL, NEIGHBOR);
    let refused = every.iter().position(|frame| frame.ends_with("pid 01 260 octets")).unwrap();
    let again = [
        "VM1LNX-1>K1URF I s2 r2 pid 01 260 octets",
        "VM1LNX-1>K1URF RR r2 p",
        "K1URF>VM1LNX-1 RR r2 f",
    ];
    let mut expected: Vec<&str> = again.into_iter().cycle().take(5 * again.len()).collect();
    expected.push(again[0]);
    assert_eq!(every[refused..], expected, "{}", linux.log());
    assert_eq!(caller.output(), "connected\nwrote 257\n");
    assert!(
        linux.log_says("code=O: an I field of 260 octets, longer than the 256 the link takes"),
        "{}",
        linux.log()
    );
}

#[test]
#[ignore = "needs the Linux VM: tools/interop.sh"]
fn r1_r3_with_the_options_packetd_takes_257_octets_written_on_a_call_it_placed() {
    let mut linux = routed(&LINUX);
    let (guest, packetd) = packetd_calls_and_guest_writes(&linux, "257");
    let frames = linux.frames();
    let seen = Seen {
        guest,
        packetd,
        fields: information(&frames, NEIGHBOR, CALL),
        packets: rose(&frames, CALL, NEIGHBOR),
    };
    let expected = Seen {
        guest:
            "listening\naccepted from K1URF-5 at 2080175502\nwrote 257\nread: ENOTCONN\nclosed\n"
                .to_owned(),
        packetd: "a packet of 257 octets".to_owned(),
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
#[ignore = "needs the Linux VM: tools/interop.sh"]
fn r2_r3_700_octets_go_as_three_segments_of_one_703_octet_packet_that_packetd_takes_with_the_options()
 {
    let mut linux = routed(&LINUX);
    let (guest, packetd) = packetd_calls_and_guest_writes(&linux, "700");
    let frames = linux.frames();
    let seen = Seen {
        guest,
        packetd,
        fields: information(&frames, NEIGHBOR, CALL),
        packets: rose(&frames, CALL, NEIGHBOR),
    };
    let expected = Seen {
        guest:
            "listening\naccepted from K1URF-5 at 2080175502\nwrote 700\nread: ENOTCONN\nclosed\n"
                .to_owned(),
        packetd: "a packet of 700 octets".to_owned(),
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
    assert_eq!(reassembled(&frames, NEIGHBOR, CALL), ["703 octets: data 50 s0 r0 700 octets"]);
}

#[test]
#[ignore = "needs the Linux VM: tools/interop.sh"]
fn r3_packetd_resets_a_call_it_answered_for_a_client_for_257_octets_although_the_neighbor_has_long_data_packets()
 {
    let mut linux = routed(&LINUX);
    let (guest, packetd) = guest_calls_and_writes(&linux, &["fill", "257", "drain"]);
    let frames = linux.frames();
    let seen = Seen {
        guest,
        packetd,
        fields: information(&frames, NEIGHBOR, CALL),
        packets: rose(&frames, CALL, NEIGHBOR),
    };
    let expected = Seen {
        guest: "connected\nwrote 257\nread: ENOTCONN\nclosed\n".to_owned(),
        packetd: "a reset".to_owned(),
        fields: owned(&[
            "pid 01 3 octets",
            "pid 01 61 octets",
            "pid 01 260 octets",
            "pid 01 3 octets",
            "pid 01 260 octets",
            "pid 01 3 octets",
        ]),
        packets: owned(&[
            "K1URF>VM1LNX-1 restart request: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF restart confirmation",
            "VM1LNX-1>K1URF call request 1: VM1LNX-6 at 2080175501 to K1URF-9 at 2080175502",
            "K1URF>VM1LNX-1 call accepted 1",
            "VM1LNX-1>K1URF data 1 s0 r0 257 octets",
            "K1URF>VM1LNX-1 reset request 1: local procedure error, diagnostic 39",
            "K1URF>VM1LNX-1 clear request 1: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF reset confirmation 1",
            "VM1LNX-1>K1URF data 1 s0 r0 257 octets",
            "VM1LNX-1>K1URF clear confirmation 1",
        ]),
    };
    assert_eq!(seen, expected, "{}", linux.log());
}

#[test]
#[ignore = "needs the Linux VM: tools/interop.sh"]
fn r2_without_segment_unnegotiated_packetd_drops_the_segments_and_resets_on_the_next_packet() {
    let mut linux = routed(&without("segment-unnegotiated"));
    let (guest, packetd) =
        guest_calls_and_writes(&linux, &["fill", "700", "write", "after\\r", "drain"]);
    let frames = linux.frames();
    let seen = Seen {
        guest,
        packetd,
        fields: information(&frames, NEIGHBOR, CALL),
        packets: rose(&frames, CALL, NEIGHBOR),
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
            "VM1LNX-1>K1URF restart confirmation",
            "VM1LNX-1>K1URF call request 1: VM1LNX-6 at 2080175501 to K1URF-9 at 2080175502",
            "K1URF>VM1LNX-1 call accepted 1",
            "VM1LNX-1>K1URF data 1 s1 r0 6 octets",
            "K1URF>VM1LNX-1 RR 1 r0",
            "K1URF>VM1LNX-1 reset request 1: DTE originated, diagnostic 0",
            "K1URF>VM1LNX-1 clear request 1: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF reset confirmation 1",
            "VM1LNX-1>K1URF data 1 s1 r0 6 octets",
            "VM1LNX-1>K1URF clear confirmation 1",
        ]),
    };
    assert_eq!(seen, expected, "{}", linux.log());
    assert_eq!(
        reassembled(&frames, NEIGHBOR, CALL),
        ["703 octets: data 1 s0 r0 700 octets", "703 octets: data 1 s0 r0 700 octets"]
    );
}

#[test]
#[ignore = "needs the Linux VM: tools/interop.sh"]
fn r3_without_long_data_packets_packetd_resets_the_call_for_the_703_octet_packet() {
    let mut linux = routed(&without("long-data-packets"));
    let (guest, packetd) = guest_calls_and_writes(&linux, &["fill", "700", "drain"]);
    let frames = linux.frames();
    let seen = Seen {
        guest,
        packetd,
        fields: information(&frames, NEIGHBOR, CALL),
        packets: rose(&frames, CALL, NEIGHBOR),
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
            "VM1LNX-1>K1URF restart confirmation",
            "VM1LNX-1>K1URF call request 1: VM1LNX-6 at 2080175501 to K1URF-9 at 2080175502",
            "K1URF>VM1LNX-1 call accepted 1",
            "K1URF>VM1LNX-1 reset request 1: local procedure error, diagnostic 39",
            "K1URF>VM1LNX-1 clear request 1: DTE originated, diagnostic 0",
            "VM1LNX-1>K1URF reset confirmation 1",
            "VM1LNX-1>K1URF clear confirmation 1",
        ]),
    };
    assert_eq!(seen, expected, "{}", linux.log());
    assert_eq!(
        reassembled(&frames, NEIGHBOR, CALL),
        ["703 octets: data 1 s0 r0 700 octets", "703 octets: data 1 s0 r0 700 octets"]
    );
}

#[test]
#[ignore = "needs the Linux VM: tools/interop.sh"]
fn r3_r4_without_message_per_packet_packetd_splits_263_octets_and_linux_reads_253_then_10() {
    let (mut linux, packetd, guest) = packetd_sends(&without("message-per-packet"));
    let frames = linux.frames();
    let seen = Seen {
        guest,
        packetd,
        fields: information(&frames, CALL, NEIGHBOR),
        packets: rose(&frames, CALL, NEIGHBOR),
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
#[ignore = "needs the Linux VM: tools/interop.sh"]
fn r3_r4_with_message_per_packet_packetd_sends_263_octets_as_one_packet_that_linux_reads_whole() {
    let (mut linux, packetd, guest) = packetd_sends(&LINUX);
    let frames = linux.frames();
    let seen = Seen {
        guest,
        packetd,
        fields: information(&frames, CALL, NEIGHBOR),
        packets: rose(&frames, CALL, NEIGHBOR),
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
    assert_eq!(reassembled(&frames, CALL, NEIGHBOR), ["266 octets: data 50 s0 r0 263 octets"]);
}

fn transmitted(guest: &Guest) -> u64 {
    let count = guest.run("cat /sys/class/net/rose0/statistics/tx_packets");
    count.trim().parse().expect("a packet count")
}

#[test]
#[ignore = "needs the Linux VM: tools/interop.sh"]
fn r7_three_pings_through_rose0_count_as_transmitted_and_none_reaches_the_channel() {
    let mut linux = Station::new().start(Guest::reset());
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
#[ignore = "needs the Linux VM: tools/interop.sh"]
fn r8_siocrsgfacilities_fails_on_a_rose_socket() {
    let guest = Guest::reset();
    let program = guest.spawn("facilities", "sock", &["rose", "socket", "facilities"]);
    assert_eq!(program.exited(Duration::from_secs(10)), "SIOCRSGFACILITIES: ENOTTY\nclosed\n");
}

fn ui_to(linux: &Linux, call: &str) {
    let (sent, _, said) = bins().place_call(&[
        call,
        "--from",
        CALL,
        "--port",
        PORT,
        "--msg",
        "HELLO",
        "--sessions",
        &linux.sessions,
    ]);
    assert!(sent, "{said}");
}

#[test]
#[ignore = "needs the Linux VM: tools/interop.sh"]
fn a1_only_a_datagram_socket_connected_to_the_sender_gets_the_ui_frame_and_without_pidincl_loses_an_octet()
 {
    let mut linux = Station::new().start(Guest::reset());
    let unconnected = linux.guest.spawn(
        "unconnected",
        "sock",
        &["ax25", "datagram", "VM1LNX-8", "VM1LNX-1", "recv"],
    );
    unconnected.wait_for("bound\n");
    let connected = linux.guest.spawn(
        "connected",
        "sock",
        &["ax25", "datagram", "VM1LNX-1", "VM1LNX-1", "connect", CALL, "recv"],
    );
    connected.wait_for("connected\n");
    ui_to(&linux, "VM1LNX-8");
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
                "K1URF>VM1LNX-8 UI pid f0 5 octets",
                "K1URF>VM1LNX-1 UI pid f0 5 octets",
                "K1URF>VM1LNX-1 UI pid f0 5 octets",
            ])
        ),
        "{}",
        linux.log()
    );
}
