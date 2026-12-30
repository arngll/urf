// SPDX-License-Identifier: ISC

use std::path::Path;
use std::time::Duration;

use interop::packetd as support;
use support::ax25_listen;
use support::digipeat::{end_station, ipmodemd, relay_station};
use support::{
    Node, Packetd, bins, bpq_config, free_ports, linbpq_bin, listening, log_dir, say_and_hang_up,
    tail,
};
use testkit::linbpq;
use testkit::packetd::Bins;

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
    let cfg = bpq_config(&linbpq::Config {
        nodecall,
        alias: "BPQNOD",
        peers: through,
        udp,
        telnet,
        ..linbpq::Config::default()
    });
    let at = dir.join(name);
    std::fs::create_dir_all(&at).unwrap();
    linbpq::start(bin, &at, &cfg, telnet, &dir.join(format!("{name}.log")), &[])
}

/// The station in the middle: the processes that are it, and the UDP
/// address both its neighbors send to.
struct Relay {
    children: std::vec::Vec<support::ChildGuard>,
    udp: u16,
}

fn relay(bins: &Bins, dir: &Path, call: &str, alias: &str, ends: [(&str, u16); 2]) -> Relay {
    let [(first, first_udp), (second, second_udp)] = ends;
    let peers = [("2m", first, first_udp), ("70cm", second, second_udp)];
    let (mut radio, modem) = ipmodemd(bins, dir, "digi", 0, &peers);
    let udp = radio.bound("socket.udp", Duration::from_secs(10)).port();
    let children = std::vec![
        radio,
        Packetd::start(bins, dir, "digi", &relay_station(&modem, call, alias, ["2m", "70cm"]),)
            .child,
    ];
    Relay { children, udp }
}

#[test]
fn a_call_packetd_digipeats_between_two_linbpq_reaches_the_far_end() {
    let bin = linbpq_bin();
    let dir = log_dir();
    let bins = bins();
    let [a_udp, b_udp, a_telnet, b_telnet] = free_ports::<4>();
    // packetd in the middle, a radio to each LinBPQ.
    let middle = relay(&bins, &dir, "VK3XX", "RELAY", [("G8BPQ-5", a_udp), ("G8BPQ-6", b_udp)]);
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
    node.try_expect("Connected to G8BPQ-6", Duration::from_secs(60)).unwrap_or_else(|why| {
        panic!(
            "the digipeated call did not come up:\n{why}\nA:\n{}\ndigi:\n{}\nB:\n{}",
            tail(&dir.join("bpq-a.log")),
            tail(&dir.join("digi.log")),
            tail(&dir.join("bpq-b.log"))
        )
    });
    node.say("PORTS");
    node.try_expect("AXIP", Duration::from_secs(10)).unwrap_or_else(|why| {
        panic!(
            "the far end did not answer through the digipeater:\n{why}\nA:\n{}\ndigi:\n{}\nB:\n{}",
            tail(&dir.join("bpq-a.log")),
            tail(&dir.join("digi.log")),
            tail(&dir.join("bpq-b.log"))
        )
    });
}

#[test]
fn a_call_from_packetd_through_packetd_reaches_linbpq() {
    let bin = linbpq_bin();
    let dir = log_dir();
    let bins = bins();
    let [a_udp, b_udp, telnet] = free_ports::<3>();
    let middle = relay(&bins, &dir, "VK3XX", "RELAY", [("N7LEM", a_udp), ("G8BPQ-7", b_udp)]);
    let d_udp = middle.udp;
    let mut children = middle.children;

    let (radio, a_modem) = ipmodemd(&bins, &dir, "a", a_udp, &[("2m", "RELAY", d_udp)]);
    children.push(radio);
    let a = Packetd::start(&bins, &dir, "a", &end_station(&a_modem, "N7LEM", "2m"));
    let a_client_socket = a.client.url();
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
        "--client",
        &a_client_socket,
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
fn a_call_from_linbpq_through_packetd_reaches_packetd() {
    let bin = linbpq_bin();
    let dir = log_dir();
    let bins = bins();
    let [a_udp, b_udp, telnet] = free_ports::<3>();
    let middle = relay(&bins, &dir, "VK3XX", "RELAY", [("G8BPQ-8", a_udp), ("VK2DOT", b_udp)]);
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
    let (radio, b_modem) = ipmodemd(&bins, &dir, "b", b_udp, &[("70cm", "RELAY", d_udp)]);
    children.push(radio);
    let b = Packetd::start(&bins, &dir, "b", &end_station(&b_modem, "VK2DOT", "70cm"));
    let b_client_socket = b.client.url();
    children.push(b.child);

    // The packetd at the far end greets whoever calls it.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&b_client_socket, ax25_listen("VK2DOT")));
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
