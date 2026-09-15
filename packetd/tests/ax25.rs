// SPDX-License-Identifier: MIT

//! AX.25 between two ukza over the ether, with no radio and no
//! environment variable: A listens, and `call` from B connects, sends
//! a line, and gets A's greeting.  A listens on its own callsign in
//! one test and on a service SSID of it in the other, which is how a
//! BBS or a chat is addressed.
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md).

use std::path::Path;
use std::process::Command;
use std::time::Duration;

mod support;
use support::{
    ChildGuard, LogDir, free_ports, listening, log_dir, serve_circuit, spawn, station, tail,
    wait_for_port, write_file,
};

/// A ukza station on the ether's 2m channel that does AX.25 alone.
fn ukza_config(modem: &str, callsign: &str) -> String {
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
"#
    )
}

/// The ether and the two stations on it, N7LEM and VK2DOT, each with
/// a session service to listen and call on.  The guards stay until
/// the test ends, which is what stops the processes.
struct Ether {
    dir: LogDir,
    _ether: ChildGuard,
    _a: ChildGuard,
    _b: ChildGuard,
    a_sessions: String,
    b_sessions: String,
}

/// Start the ether's 2m channel and both stations on it.
fn ether() -> Ether {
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
    let a_config = write_file(&dir, "a.kdl", &ukza_config(&modem, "N7LEM"));
    let b_config = write_file(&dir, "b.kdl", &ukza_config(&modem, "VK2DOT"));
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
    Ether {
        dir,
        _ether,
        _a,
        _b,
        a_sessions: format!("http://127.0.0.1:{a_port}"),
        b_sessions: format!("http://127.0.0.1:{b_port}"),
    }
}

#[test]
fn an_ax25_call_between_two_ukza_reaches_the_listener_and_answers() {
    let ether = ether();
    let (dir, a_sessions, b_sessions) = (&ether.dir, &ether.a_sessions, &ether.b_sessions);

    let runtime = tokio::runtime::Runtime::new().unwrap();

    // A listens on its callsign, on every port, before B calls.
    let listener = runtime.block_on(listening(
        a_sessions,
        usession::listen_request::Listen::Ax25(usession::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(serve_circuit(
        listener,
        "hello from N7LEM",
        usession::Protocol::Ax25,
        Some(1),
        None,
    ));

    // The call from B, over AX.25 on port 1.
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "N7LEM",
            "--from",
            "VK2DOT",
            "--protocol",
            "ax25",
            "--port",
            "1",
            "--sessions",
            b_sessions,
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
        stderr.contains("connected to N7LEM") && stderr.contains("over PROTOCOL_AX25"),
        "the call was not placed over AX.25:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );
    assert!(
        stdout.contains("hello from N7LEM"),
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
}

/// A service has a callsign of its own -- a BBS on an SSID, a chat --
/// which no port is named for.  The station answers there because a
/// listener says it does, on the port the call was heard on.
#[test]
fn an_ax25_call_to_a_service_callsign_reaches_its_listener() {
    let ether = ether();
    let (dir, a_sessions, b_sessions) = (&ether.dir, &ether.a_sessions, &ether.b_sessions);

    let runtime = tokio::runtime::Runtime::new().unwrap();

    // The BBS on N7LEM-4, where the port is N7LEM and nothing else
    // on the station answers to the SSID.
    let listener = runtime.block_on(listening(
        a_sessions,
        usession::listen_request::Listen::Ax25(usession::Ax25Listen {
            station: Some(station("N7LEM-4")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(serve_circuit(
        listener,
        "hello from the BBS",
        usession::Protocol::Ax25,
        Some(1),
        None,
    ));

    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "N7LEM-4",
            "--from",
            "VK2DOT",
            "--protocol",
            "ax25",
            "--port",
            "1",
            "--sessions",
            b_sessions,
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
        stderr.contains("connected to N7LEM-4") && stderr.contains("over PROTOCOL_AX25"),
        "the call to the service callsign was not answered:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );
    assert!(
        stdout.contains("hello from the BBS"),
        "the service's greeting did not reach the caller:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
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
