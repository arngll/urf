// SPDX-License-Identifier: MIT

//! ROSE between two ukza over the ether: each is the other's neighbour
//! and route, A serves its X.121 address, and `call --protocol rose`
//! from B, calling N7LEM-9 there, restarts the link, places the call,
//! and gets A's greeting.
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md), rose.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

mod support;
use support::{
    free_ports, listening, log_dir, plain, serve_circuit, spawn, station, tail, wait_for_port,
    write_file,
};

/// A ukza station on the ether's 2m channel that does ROSE at
/// `address`, with these `route` lines.
fn ukza_config_routing(
    modem: &str,
    sessions: u16,
    callsign: &str,
    address: &str,
    routes: &str,
) -> String {
    format!(
        r#"
node {{
    callsign "{callsign}"
    hamaddr "{callsign}"
}}

sessions {{
    address tcp "127.0.0.1" {sessions}
}}

modem "tw" {{
    address url "{modem}"
}}

port "vhf" {{
    number 1
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}}

rose {{
    address "{address}"
{routes}
}}
"#
    )
}

/// A ukza station on the ether's 2m channel that does ROSE at
/// `address`, reaching `other_address` through `other`.
fn ukza_config(
    modem: &str,
    sessions: u16,
    callsign: &str,
    address: &str,
    other: &str,
    other_address: &str,
) -> String {
    ukza_config_routing(
        modem,
        sessions,
        callsign,
        address,
        &format!("    route \"{other_address}\" via=\"{other}\" port=1"),
    )
}

#[test]
fn a_rose_call_between_two_ukza_reaches_the_listener_and_answers() {
    let [ether_port, a_port, b_port] = free_ports::<3>();
    let dir = log_dir();

    let _ether = spawn(
        Path::new(env!("CARGO_BIN_EXE_ether")),
        &[
            "--listen",
            &format!("127.0.0.1:{ether_port}"),
            "--channel",
            "2m",
        ],
        &dir.join("ether.log"),
    );
    wait_for_port("ether", ether_port, Duration::from_secs(10));

    let modem = format!("http://127.0.0.1:{ether_port}");
    let a_config = write_file(
        &dir,
        "a.kdl",
        &ukza_config(
            &modem,
            a_port,
            "N7LEM",
            "2080000001",
            "VK2DOT",
            "2080000002",
        ),
    );
    let b_config = write_file(
        &dir,
        "b.kdl",
        &ukza_config(
            &modem,
            b_port,
            "VK2DOT",
            "2080000002",
            "N7LEM",
            "2080000001",
        ),
    );
    let _a = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[a_config.to_str().unwrap()],
        &dir.join("a.log"),
    );
    let _b = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[b_config.to_str().unwrap()],
        &dir.join("b.log"),
    );
    wait_for_port("A", a_port, Duration::from_secs(10));
    wait_for_port("B", b_port, Duration::from_secs(10));
    let a_sessions = format!("http://127.0.0.1:{a_port}");
    let b_sessions = format!("http://127.0.0.1:{b_port}");

    let runtime = tokio::runtime::Runtime::new().unwrap();

    // A serves whatever is dialled over ROSE, before B calls.
    let listener = runtime.block_on(listening(
        &a_sessions,
        usession::listen_request::Listen::Rose(usession::RoseListen { address: None }),
    ));
    let server = runtime.spawn(serve_circuit(
        listener,
        "hello from NODEA",
        usession::Protocol::Rose,
        None,
        Some(station("VK2DOT-5")),
    ));

    // The call from B, over ROSE.
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "2080000001",
            "--from",
            "VK2DOT-5",
            "--protocol",
            "rose",
            "--to-call",
            "N7LEM-9",
            "--sessions",
            &b_sessions,
            "--send",
            "hello from the caller",
            "--seconds",
            "10",
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("connected to 2080000001") && stderr.contains("over PROTOCOL_ROSE"),
        "the call was not placed over ROSE:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );
    assert!(
        stdout.contains("hello from NODEA"),
        "the listener's greeting did not reach the caller:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
    let a_log = plain(&std::fs::read_to_string(dir.join("a.log")).unwrap());
    assert!(
        a_log.contains("ROSE: call taken") && a_log.contains("called_call=N7LEM-9"),
        "A did not take a call for N7LEM-9:\n{}",
        tail(&dir.join("a.log"))
    );
}

/// A calls C through B: B has no listener for C's address, only a
/// route to it, so it switches the call, a channel on each side,
/// and every packet either way is rewritten to the other channel.
#[test]
fn a_rose_call_through_a_transit_node_reaches_the_far_end() {
    let [ether_port, a_port, b_port, c_port] = free_ports::<4>();
    let dir = log_dir();

    let _ether = spawn(
        Path::new(env!("CARGO_BIN_EXE_ether")),
        &[
            "--listen",
            &format!("127.0.0.1:{ether_port}"),
            "--channel",
            "2m",
        ],
        &dir.join("ether.log"),
    );
    wait_for_port("ether", ether_port, Duration::from_secs(10));

    let modem = format!("http://127.0.0.1:{ether_port}");
    let a_config = write_file(
        &dir,
        "a.kdl",
        &ukza_config_routing(
            &modem,
            a_port,
            "N7LEM",
            "2080000001",
            "    route \"2080000003\" via=\"VK2DOT\" port=1",
        ),
    );
    let b_config = write_file(
        &dir,
        "b.kdl",
        &ukza_config_routing(
            &modem,
            b_port,
            "VK2DOT",
            "2080000002",
            "    route \"2080000001\" via=\"N7LEM\" port=1\n    route \"2080000003\" via=\"VK3XX\" port=1",
        ),
    );
    let c_config = write_file(
        &dir,
        "c.kdl",
        &ukza_config_routing(
            &modem,
            c_port,
            "VK3XX",
            "2080000003",
            "    route \"2080000001\" via=\"VK2DOT\" port=1",
        ),
    );
    let _a = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[a_config.to_str().unwrap()],
        &dir.join("a.log"),
    );
    let _b = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[b_config.to_str().unwrap()],
        &dir.join("b.log"),
    );
    let _c = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[c_config.to_str().unwrap()],
        &dir.join("c.log"),
    );
    wait_for_port("A", a_port, Duration::from_secs(10));
    wait_for_port("B", b_port, Duration::from_secs(10));
    wait_for_port("C", c_port, Duration::from_secs(10));
    let a_sessions = format!("http://127.0.0.1:{a_port}");
    let c_sessions = format!("http://127.0.0.1:{c_port}");
    let logs = || {
        format!(
            "A:\n{}\nB:\n{}\nC:\n{}",
            tail(&dir.join("a.log")),
            tail(&dir.join("b.log")),
            tail(&dir.join("c.log"))
        )
    };

    let runtime = tokio::runtime::Runtime::new().unwrap();

    // C serves whatever is dialled over ROSE, before A calls.
    let listener = runtime.block_on(listening(
        &c_sessions,
        usession::listen_request::Listen::Rose(usession::RoseListen { address: None }),
    ));
    let server = runtime.spawn(serve_circuit(
        listener,
        "hello from NODEC",
        usession::Protocol::Rose,
        None,
        Some(station("N7LEM-5")),
    ));

    // The call from A, through B, over ROSE.
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "2080000003",
            "--from",
            "N7LEM-5",
            "--protocol",
            "rose",
            "--to-call",
            "VK3XX-9",
            "--sessions",
            &a_sessions,
            "--send",
            "hello from the caller",
            "--seconds",
            "10",
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("connected to 2080000003") && stderr.contains("over PROTOCOL_ROSE"),
        "the call was not placed over ROSE:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    assert!(
        stdout.contains("hello from NODEC"),
        "the listener's greeting did not reach the caller:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
    let b_log = || plain(&std::fs::read_to_string(dir.join("b.log")).unwrap());
    assert!(
        b_log().contains("ROSE: call switched") && b_log().contains("called=2080-000003"),
        "B did not switch the call:\n{}",
        logs()
    );
    // The pairing ends when C's CLEAR CONFIRMATION crosses B, which
    // is after the caller has gone.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !b_log().contains("ROSE: switched call over") {
        assert!(
            std::time::Instant::now() < deadline,
            "B did not end the pairing when the call cleared:\n{}",
            logs()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let c_log = plain(&std::fs::read_to_string(dir.join("c.log")).unwrap());
    assert!(
        c_log.contains("ROSE: call taken") && c_log.contains("called_call=VK3XX-9"),
        "C did not take a call for VK3XX-9:\n{}",
        logs()
    );
}
