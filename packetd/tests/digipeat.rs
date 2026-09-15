// SPDX-License-Identifier: MIT

//! Three stations, the middle one repeating for the other two.
//!
//! Each link is its own UDP pair, so the station in the middle hears
//! one neighbour on one port and the other on the other, and repeats
//! across (`digipeat-to`, BPQ's cross-port digipeating).  LinBPQ does
//! it the other way round, resolving each destination callsign to its
//! own peer on one port, so both shapes appear here.
//!
//! The geometries, caller to digipeater to destination: ukza through
//! ukza to ukza, ukza through LinBPQ to ukza (in `linbpq.rs`, where
//! LinBPQ's configuration lives), LinBPQ through ukza to LinBPQ, ukza
//! through ukza to LinBPQ, and LinBPQ through ukza to ukza.
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md).

use std::path::Path;
use std::process::Command;
use std::time::Duration;

mod support;
use support::{
    Node, bpq_config, free_ports, linbpq_bin, listening, log_dir, say_and_hang_up, spawn, station,
    tail, wait_for_port, write_file,
};

/// A ukza with one port per neighbour, each repeating to the other.
///
/// One modem serves both: a channel per neighbour, since each link is
/// its own UDP pair.
fn relay_config(modem: u16, callsign: &str, alias: &str, channels: [&str; 2]) -> String {
    let ports: String = channels
        .iter()
        .enumerate()
        .map(|(i, channel)| {
            let number = i + 1;
            let other = if number == 1 { 2 } else { 1 };
            format!(
                r#"
port "p{number}" {{
    number {number}
    modem "tw"
    channel "{channel}"
    modulation "AFSK1200"
    framing "HDLC"
    digipeat-aliases "{alias}"
    digipeat-to {other}
}}
"#
            )
        })
        .collect();
    format!(
        r#"
node {{
    callsign "{callsign}"
    hamaddr "{callsign}"
}}
modem "tw" {{
    address "http://127.0.0.1:{modem}"
}}
{ports}"#
    )
}

/// A ukza with one port, for an end of the chain.
fn end_config(modem: u16, callsign: &str, channel: &str) -> String {
    format!(
        r#"
node {{
    callsign "{callsign}"
    hamaddr "{callsign}"
}}

modem "tw" {{
    address "http://127.0.0.1:{modem}"
}}

port "p1" {{
    number 1
    modem "tw"
    channel "{channel}"
    modulation "AFSK1200"
    framing "HDLC"
}}
"#
    )
}

/// One `axudp` for a station: `bind` is its UDP address, and each
/// channel names a neighbour to reach on it.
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

/// A ukza on the modem given.
fn ukza(dir: &Path, name: &str, config: &str, modem: u16, sessions: u16) -> support::ChildGuard {
    let path = write_file(dir, &format!("{name}.kdl"), config);
    let args = std::vec![
        path.to_str().unwrap().to_owned(),
        "--address".to_owned(),
        format!("http://127.0.0.1:{modem}"),
        "--sessions".to_owned(),
        format!("127.0.0.1:{sessions}"),
    ];
    let borrowed: std::vec::Vec<&str> = args.iter().map(String::as_str).collect();
    let child = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &borrowed,
        &dir.join(format!("{name}.log")),
    );
    wait_for_port("ukza", sessions, Duration::from_secs(20));
    child
}

#[test]
fn a_call_ukza_digipeats_between_two_ukza_reaches_the_far_end() {
    let dir = log_dir();
    let [a_udp, d_udp, b_udp, a_modem, d_modem, b_modem] = free_ports::<6>();
    let [a_sessions, d_sessions, b_sessions] = free_ports::<3>();
    // The station in the middle has a channel per neighbour, and each
    // of its ports repeats to the other.
    let _running = std::vec![
        axudp(&dir, "a", a_modem, a_udp, &[("2m", d_udp)]),
        axudp(
            &dir,
            "digi",
            d_modem,
            d_udp,
            &[("2m", a_udp), ("70cm", b_udp)],
        ),
        axudp(&dir, "b", b_modem, b_udp, &[("70cm", d_udp)]),
        ukza(
            &dir,
            "a",
            &end_config(a_modem, "N7LEM", "2m"),
            a_modem,
            a_sessions
        ),
        ukza(
            &dir,
            "digi",
            &relay_config(d_modem, "VK3XX", "RELAY", ["2m", "70cm"]),
            d_modem,
            d_sessions,
        ),
        ukza(
            &dir,
            "b",
            &end_config(b_modem, "VK2DOT", "70cm"),
            b_modem,
            b_sessions
        ),
    ];

    // The far end greets whoever calls it.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &format!("http://127.0.0.1:{b_sessions}"),
        usession::listen_request::Listen::Ax25(usession::Ax25Listen {
            station: Some(station("VK2DOT")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(say_and_hang_up(listener, "VK2DOT behind the relay"));

    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "VK2DOT",
            "--from",
            "N7LEM",
            "--protocol",
            "ax25",
            "--port",
            "1",
            "--via",
            "RELAY",
            "--sessions",
            &format!("http://127.0.0.1:{a_sessions}"),
            "--seconds",
            "30",
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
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
/// address both its neighbours send to.
struct Relay {
    children: std::vec::Vec<support::ChildGuard>,
    udp: u16,
}

fn relay(dir: &Path, call: &str, alias: &str, sessions: u16, ends: (u16, u16)) -> Relay {
    let [udp, modem] = free_ports::<2>();
    let children = std::vec![
        axudp(dir, "digi", modem, udp, &[("2m", ends.0), ("70cm", ends.1)]),
        ukza(
            dir,
            "digi",
            &relay_config(modem, call, alias, ["2m", "70cm"]),
            modem,
            sessions,
        ),
    ];
    Relay { children, udp }
}

#[test]
fn a_call_ukza_digipeats_between_two_linbpq_reaches_the_far_end() {
    let Some(bin) = linbpq_bin() else { return };
    let dir = log_dir();
    let [a_udp, b_udp, a_telnet, b_telnet, d_sessions] = free_ports::<5>();
    // ukza in the middle, a radio to each LinBPQ.
    let middle = relay(&dir, "VK3XX", "RELAY", d_sessions, (a_udp, b_udp));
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
    let heard = node.wait_for("Connected to G8BPQ-6", Duration::from_secs(60));
    assert!(
        heard.contains("Connected to G8BPQ-6"),
        "the digipeated call did not come up:\n{heard}\nA:\n{}\ndigi:\n{}\nB:\n{}",
        tail(&dir.join("bpq-a.log")),
        tail(&dir.join("digi.log")),
        tail(&dir.join("bpq-b.log"))
    );
    let heard = node.ask("PORTS", Duration::from_secs(10));
    assert!(
        heard.contains("AXIP"),
        "the far end did not answer through the digipeater:\n{heard}\nA:\n{}\ndigi:\n{}\nB:\n{}",
        tail(&dir.join("bpq-a.log")),
        tail(&dir.join("digi.log")),
        tail(&dir.join("bpq-b.log"))
    );
}

#[test]
fn a_call_from_ukza_through_ukza_reaches_linbpq() {
    let Some(bin) = linbpq_bin() else { return };
    let dir = log_dir();
    let [a_udp, b_udp, telnet, a_sessions, d_sessions, a_modem] = free_ports::<6>();
    let middle = relay(&dir, "VK3XX", "RELAY", d_sessions, (a_udp, b_udp));
    let d_udp = middle.udp;
    let mut children = middle.children;

    children.push(axudp(&dir, "a", a_modem, a_udp, &[("2m", d_udp)]));
    children.push(ukza(
        &dir,
        "a",
        &end_config(a_modem, "N7LEM", "2m"),
        a_modem,
        a_sessions,
    ));
    children.push(bpq_end(
        &dir,
        &bin,
        "bpq",
        "G8BPQ-7",
        b_udp,
        telnet,
        &[("RELAY", d_udp), ("VK3XX", d_udp), ("N7LEM", d_udp)],
    ));

    // ukza calls LinBPQ through the ukza in the middle, and asks its
    // node something only it can answer.
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "G8BPQ-7",
            "--from",
            "N7LEM",
            "--protocol",
            "ax25",
            "--port",
            "1",
            "--via",
            "RELAY",
            "--sessions",
            &format!("http://127.0.0.1:{a_sessions}"),
            "--send",
            "PORTS",
            "--seconds",
            "30",
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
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
fn a_call_from_linbpq_through_ukza_reaches_ukza() {
    let Some(bin) = linbpq_bin() else { return };
    let dir = log_dir();
    let [a_udp, b_udp, telnet, b_sessions, d_sessions, b_modem] = free_ports::<6>();
    let middle = relay(&dir, "VK3XX", "RELAY", d_sessions, (a_udp, b_udp));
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
    children.push(ukza(
        &dir,
        "b",
        &end_config(b_modem, "VK2DOT", "70cm"),
        b_modem,
        b_sessions,
    ));

    // The ukza at the far end greets whoever calls it.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &format!("http://127.0.0.1:{b_sessions}"),
        usession::listen_request::Listen::Ax25(usession::Ax25Listen {
            station: Some(station("VK2DOT")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(say_and_hang_up(listener, "VK2DOT through the relay"));

    let mut node = Node::login(telnet);
    node.say("C 1 VK2DOT VIA RELAY");
    let heard = node.wait_for("VK2DOT through the relay", Duration::from_secs(60));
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
