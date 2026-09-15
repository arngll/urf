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
/// `address`, reaching `other_address` through `other`.
fn ukza_config(
    modem: &str,
    callsign: &str,
    address: &str,
    other: &str,
    other_address: &str,
) -> String {
    format!(
        r#"
node {{
    callsign "{callsign}"
    hamaddr "{callsign}"
}}

modem "tw" {{
    address "{modem}"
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
    route "{other_address}" via="{other}" port=1
}}
"#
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
        &ukza_config(&modem, "N7LEM", "2080000001", "VK2DOT", "2080000002"),
    );
    let b_config = write_file(
        &dir,
        "b.kdl",
        &ukza_config(&modem, "VK2DOT", "2080000002", "N7LEM", "2080000001"),
    );
    let _a = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[
            a_config.to_str().unwrap(),
            "--address",
            &modem,
            "--sessions",
            &format!("127.0.0.1:{a_port}"),
        ],
        &dir.join("a.log"),
    );
    let _b = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[
            b_config.to_str().unwrap(),
            "--address",
            &modem,
            "--sessions",
            &format!("127.0.0.1:{b_port}"),
        ],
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
