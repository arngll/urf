// SPDX-License-Identifier: MIT

//! A modem on the same host is reached over a Unix domain socket:
//! the ether listens on a path, and two ukza name it in their modem
//! tables, and a call goes between them as it does over TCP.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

mod support;
use support::{
    ChildGuard, client_at, free_ports, listening, log_dir, serve_circuit, socket_at, spawn,
    station, tail, wait_for_port, wait_for_socket, write_file,
};

/// A ukza station on the ether at `socket`, doing AX.25 alone.
fn ukza_config(socket: &Path, sessions: u16, callsign: &str) -> String {
    format!(
        r#"
node {{
    callsign "{callsign}"
    hamaddr "{callsign}"
}}

sessions {{
    address tcp "127.0.0.1" {sessions}
}}

modem "ether" {{
    address unix "{}"
}}

port "vhf" {{
    modem "ether"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}}
"#,
        socket.display()
    )
}

#[test]
fn a_call_goes_between_two_ukza_on_a_modem_at_a_socket_path() {
    let [a_port, b_port] = free_ports::<2>();
    let dir = log_dir();
    let socket = socket_at(&dir, "ether.sock");

    let _ether: ChildGuard = spawn(
        Path::new(env!("CARGO_BIN_EXE_ether")),
        &["--listen", socket.to_str().unwrap(), "--channel", "2m"],
        &dir.join("ether.log"),
    );
    wait_for_socket("ether", &socket, Duration::from_secs(10));

    let a_config = write_file(&dir, "a.kdl", &ukza_config(&socket, a_port, "N7LEM"));
    let b_config = write_file(&dir, "b.kdl", &ukza_config(&socket, b_port, "VK2DOT"));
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
    let listener = runtime.block_on(listening(
        &a_sessions,
        usession::listen_request::Listen::Ax25(usession::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(serve_circuit(
        listener,
        "hello over the socket",
        "hello from the caller",
        usession::Protocol::Ax25,
        Some("vhf"),
        None,
    ));

    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "N7LEM",
            "--from",
            "VK2DOT",
            "--protocol",
            "ax25",
            "--port",
            "vhf",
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
        stdout.contains("hello over the socket"),
        "the greeting did not reach the caller:\nstdout: {stdout}\nstderr: {stderr}\nether:\n{}\nA:\n{}\nB:\n{}",
        tail(&dir.join("ether.log")),
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
}

/// The session interface is reached over a socket too: a ukza told
/// to serve sessions at a path answers a client that dials it.
#[test]
fn the_session_interface_is_served_on_a_socket_path() {
    let [ether_port] = free_ports::<1>();
    let dir = log_dir();
    let sessions = socket_at(&dir, "a.sessions.sock");

    let _ether: ChildGuard = spawn(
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

    let config = write_file(
        &dir,
        "a.kdl",
        &format!(
            r#"
node {{
    callsign "N7LEM"
    hamaddr "N7LEM"
}}
sessions {{
    address unix "{}"
}}
modem "ether" {{
    address url "http://127.0.0.1:{ether_port}"
}}
port "vhf" {{
    modem "ether"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}}
"#,
            sessions.display()
        ),
    );
    let _a = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[config.to_str().unwrap()],
        &dir.join("a.log"),
    );
    wait_for_socket("ukza", &sessions, Duration::from_secs(10));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let ports = runtime.block_on(async {
        let mut client = client_at(&format!("unix:{}", sessions.display())).await;
        client
            .ports(usession::PortsRequest {})
            .await
            .unwrap()
            .into_inner()
            .ports
    });
    assert_eq!(
        ports,
        [
            usession::Port {
                name: "vhf".into(),
                station: Some(station("N7LEM")),
                modem: "ether".into(),
                channel: "2m".into(),
            },
            // The loopback, where a call to an address this station
            // answers at is served.  No modem and no channel: it is
            // the one port nothing is transmitted on.
            usession::Port {
                name: "LOCAL".into(),
                station: Some(station("N7LEM")),
                modem: String::new(),
                channel: String::new(),
            }
        ]
    );
}
