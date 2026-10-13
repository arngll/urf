// SPDX-License-Identifier: ISC

//! Three stations, the middle one repeating for the other two.
//!
//! Each link is its own UDP pair, so the station in the middle hears
//! one neighbor on one port and the other on the other, and repeats
//! across (`digipeat-to`, BPQ's cross-port digipeating).  LinBPQ does
//! it the other way round, resolving each destination callsign to its
//! own peer on one port, so both shapes appear here.
//!
//! The geometries, caller to digipeater to destination: packetd through
//! packetd to packetd, packetd through LinBPQ to packetd (in `linbpq.rs`, where
//! LinBPQ's configuration lives), LinBPQ through packetd to LinBPQ, packetd
//! through packetd to LinBPQ, and LinBPQ through packetd to packetd.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md).

use std::path::Path;
use std::time::Duration;

mod support;
use support::{
    Address, Node, Packetd, Station, bins, bpq_config, free_ports, linbpq_bin, listening, log_dir,
    say_and_hang_up, spawn, station, tail, wait_for_port, write_file,
};
use testkit::packetd::Bins;

/// The station in the middle: a port on each channel, each repeating
/// to the other for `alias`, on the modem at `modem`.
fn relay_station(modem: u16, callsign: &str, alias: &str, channels: [&str; 2]) -> Station {
    let [first, second] = channels;
    Station::new(callsign, &modem_at(modem))
        .port_with(
            "p1",
            first,
            &format!("digipeat-aliases \"{alias}\"\ndigipeat-to 2"),
        )
        .port_with(
            "p2",
            second,
            &format!("digipeat-aliases \"{alias}\"\ndigipeat-to 1"),
        )
}

/// A packetd with one port, for an end of the chain.
fn end_station(modem: u16, callsign: &str, channel: &str) -> Station {
    Station::new(callsign, &modem_at(modem)).port("p1", channel)
}

/// The modem `axudp` serves on `port`.
fn modem_at(port: u16) -> Address {
    Address::Tcp(std::net::SocketAddr::from(([127, 0, 0, 1], port)))
}

/// One `axudp` for a station: `bind` is its UDP address, and each
/// channel names a neighbor to reach on it.
fn axudp(
    dir: &Path,
    name: &str,
    modem: u16,
    bind: u16,
    peers: &[(&str, u16)],
) -> support::ChildGuard {
    let mut args = std::vec![
        "--listen".to_owned(),
        format!("127.0.0.1:{modem}"),
        "--bind".to_owned(),
        format!("127.0.0.1:{bind}"),
    ];
    for (channel, at) in peers {
        args.push("--peer".to_owned());
        args.push(format!("{channel}=127.0.0.1:{at}"));
    }
    let borrowed: std::vec::Vec<&str> = args.iter().map(String::as_str).collect();
    let child = spawn(
        Path::new(env!("CARGO_BIN_EXE_axudp")),
        &borrowed,
        &dir.join(format!("axudp-{name}.log")),
    );
    wait_for_port("axudp", modem, Duration::from_secs(10));
    child
}

#[test]
fn a_call_packetd_digipeats_between_two_packetd_reaches_the_far_end() {
    let dir = log_dir();
    let bins = bins();
    let [a_udp, d_udp, b_udp, a_modem, d_modem, b_modem] = free_ports::<6>();
    // The station in the middle has a channel per neighbor, and each
    // of its ports repeats to the other.
    let _radios = [
        axudp(&dir, "a", a_modem, a_udp, &[("2m", d_udp)]),
        axudp(
            &dir,
            "digi",
            d_modem,
            d_udp,
            &[("2m", a_udp), ("70cm", b_udp)],
        ),
        axudp(&dir, "b", b_modem, b_udp, &[("70cm", d_udp)]),
    ];
    let a = Packetd::start(&bins, &dir, "a", &end_station(a_modem, "N7LEM", "2m"));
    let _digi = Packetd::start(
        &bins,
        &dir,
        "digi",
        &relay_station(d_modem, "VK3XX", "RELAY", ["2m", "70cm"]),
    );
    let b = Packetd::start(&bins, &dir, "b", &end_station(b_modem, "VK2DOT", "70cm"));

    // The far end greets whoever calls it.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &b.sessions.url(),
        packet_api::listen_request::Listen::Ax25(packet_api::Ax25Listen {
            station: Some(station("VK2DOT")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(say_and_hang_up(listener, "VK2DOT behind the relay"));

    let (_, stdout, stderr) = bins.place_call(&[
        "VK2DOT",
        "--from",
        "N7LEM",
        "--protocol",
        "ax25",
        "--port",
        "p1",
        "--via",
        "RELAY",
        "--sessions",
        &a.sessions.url(),
        "--seconds",
        "30",
    ]);
    let logs = || {
        format!(
            "A:\n{}\ndigi:\n{}\nB:\n{}",
            tail(&dir.join("a.log")),
            tail(&dir.join("digi.log")),
            tail(&dir.join("b.log"))
        )
    };
    assert!(
        stderr.contains("connected to VK2DOT"),
        "the digipeated call did not come up:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    assert!(
        stdout.contains("VK2DOT behind the relay"),
        "the greeting did not come back through the relay:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );

    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
}

/// A LinBPQ at one end of the chain, reaching everything through the
/// station in the middle: AXIP resolves a callsign to an address, and
/// for these the address is the digipeater's.
fn bpq_end(
    dir: &Path,
    bin: &Path,
    name: &str,
    nodecall: &str,
    udp: u16,
    telnet: u16,
    through: &[(&str, u16)],
) -> support::ChildGuard {
    let cfg = bpq_config(nodecall, "BPQNOD", through, udp, telnet, false);
    let at = dir.join(name);
    std::fs::create_dir_all(&at).unwrap();
    write_file(&at, "bpq32.cfg", &cfg);
    let at = at.to_str().unwrap().to_owned();
    let child = spawn(
        &bin.join("linbpq"),
        &["-c", &at, "-l", &at, "-d", &at],
        &dir.join(format!("{name}.log")),
    );
    wait_for_port("linbpq", telnet, Duration::from_secs(20));
    child
}

/// The station in the middle: the processes that are it, and the UDP
/// address both its neighbors send to.
struct Relay {
    children: std::vec::Vec<support::ChildGuard>,
    udp: u16,
}

fn relay(bins: &Bins, dir: &Path, call: &str, alias: &str, ends: (u16, u16)) -> Relay {
    let [udp, modem] = free_ports::<2>();
    let children = std::vec![
        axudp(dir, "digi", modem, udp, &[("2m", ends.0), ("70cm", ends.1)]),
        Packetd::start(
            bins,
            dir,
            "digi",
            &relay_station(modem, call, alias, ["2m", "70cm"]),
        )
        .child,
    ];
    Relay { children, udp }
}

#[test]
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
fn a_call_packetd_digipeats_between_two_linbpq_reaches_the_far_end() {
    let bin = linbpq_bin();
    let dir = log_dir();
    let bins = bins();
    let [a_udp, b_udp, a_telnet, b_telnet] = free_ports::<4>();
    // packetd in the middle, a radio to each LinBPQ.
    let middle = relay(&bins, &dir, "VK3XX", "RELAY", (a_udp, b_udp));
    let d_udp = middle.udp;
    let mut children = middle.children;

    // Each LinBPQ reaches the other, and the digipeater, through the
    // station in the middle.
    children.push(bpq_end(
        &dir,
        &bin,
        "bpq-a",
        "G8BPQ-5",
        a_udp,
        a_telnet,
        &[("RELAY", d_udp), ("VK3XX", d_udp), ("G8BPQ-6", d_udp)],
    ));
    children.push(bpq_end(
        &dir,
        &bin,
        "bpq-b",
        "G8BPQ-6",
        b_udp,
        b_telnet,
        &[("RELAY", d_udp), ("VK3XX", d_udp), ("G8BPQ-5", d_udp)],
    ));

    // A's operator calls B through the digipeater and asks it
    // something only B can answer.
    let mut node = Node::login(a_telnet);
    node.say("C 1 G8BPQ-6 VIA RELAY");
    node.try_expect("Connected to G8BPQ-6", Duration::from_secs(60))
        .unwrap_or_else(|why| {
            panic!(
                "the digipeated call did not come up:\n{why}\nA:\n{}\ndigi:\n{}\nB:\n{}",
                tail(&dir.join("bpq-a.log")),
                tail(&dir.join("digi.log")),
                tail(&dir.join("bpq-b.log"))
            )
        });
    node.say("PORTS");
    node.try_expect("AXIP", Duration::from_secs(10))
        .unwrap_or_else(|why| {
            panic!(
                "the far end did not answer through the digipeater:\n{why}\nA:\n{}\ndigi:\n{}\nB:\n{}",
                tail(&dir.join("bpq-a.log")),
                tail(&dir.join("digi.log")),
                tail(&dir.join("bpq-b.log"))
            )
        });
}

#[test]
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
fn a_call_from_packetd_through_packetd_reaches_linbpq() {
    let bin = linbpq_bin();
    let dir = log_dir();
    let bins = bins();
    let [a_udp, b_udp, telnet, a_modem] = free_ports::<4>();
    let middle = relay(&bins, &dir, "VK3XX", "RELAY", (a_udp, b_udp));
    let d_udp = middle.udp;
    let mut children = middle.children;

    children.push(axudp(&dir, "a", a_modem, a_udp, &[("2m", d_udp)]));
    let a = Packetd::start(&bins, &dir, "a", &end_station(a_modem, "N7LEM", "2m"));
    let a_sessions = a.sessions.url();
    children.push(a.child);
    children.push(bpq_end(
        &dir,
        &bin,
        "bpq",
        "G8BPQ-7",
        b_udp,
        telnet,
        &[("RELAY", d_udp), ("VK3XX", d_udp), ("N7LEM", d_udp)],
    ));

    // packetd calls LinBPQ through the packetd in the middle, and asks its
    // node something only it can answer.
    let (_, stdout, stderr) = bins.place_call(&[
        "G8BPQ-7",
        "--from",
        "N7LEM",
        "--protocol",
        "ax25",
        "--port",
        "p1",
        "--via",
        "RELAY",
        "--sessions",
        &a_sessions,
        "--send",
        "PORTS",
        "--seconds",
        "30",
    ]);
    let logs = || {
        format!(
            "A:\n{}\ndigi:\n{}\nbpq:\n{}",
            tail(&dir.join("a.log")),
            tail(&dir.join("digi.log")),
            tail(&dir.join("bpq.log"))
        )
    };
    assert!(
        stderr.contains("connected to G8BPQ-7"),
        "the digipeated call did not come up:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    assert!(
        stdout.contains("AXIP"),
        "LinBPQ did not answer through the digipeater:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
}

#[test]
#[ignore = "stands a real LinBPQ up: tools/interop.sh"]
fn a_call_from_linbpq_through_packetd_reaches_packetd() {
    let bin = linbpq_bin();
    let dir = log_dir();
    let bins = bins();
    let [a_udp, b_udp, telnet, b_modem] = free_ports::<4>();
    let middle = relay(&bins, &dir, "VK3XX", "RELAY", (a_udp, b_udp));
    let d_udp = middle.udp;
    let mut children = middle.children;

    children.push(bpq_end(
        &dir,
        &bin,
        "bpq",
        "G8BPQ-8",
        a_udp,
        telnet,
        &[("RELAY", d_udp), ("VK3XX", d_udp), ("VK2DOT", d_udp)],
    ));
    children.push(axudp(&dir, "b", b_modem, b_udp, &[("70cm", d_udp)]));
    let b = Packetd::start(&bins, &dir, "b", &end_station(b_modem, "VK2DOT", "70cm"));
    let b_sessions = b.sessions.url();
    children.push(b.child);

    // The packetd at the far end greets whoever calls it.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &b_sessions,
        packet_api::listen_request::Listen::Ax25(packet_api::Ax25Listen {
            station: Some(station("VK2DOT")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(say_and_hang_up(listener, "VK2DOT through the relay"));

    let mut node = Node::login(telnet);
    node.say("C 1 VK2DOT VIA RELAY");
    let heard = node.expect("VK2DOT through the relay", Duration::from_secs(60));
    assert!(
        heard.contains("Connected to VK2DOT"),
        "the digipeated call did not come up:\n{heard}\nbpq:\n{}\ndigi:\n{}\nB:\n{}",
        tail(&dir.join("bpq.log")),
        tail(&dir.join("digi.log")),
        tail(&dir.join("b.log"))
    );

    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(60), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
}
