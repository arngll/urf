// SPDX-License-Identifier: MIT

//! Two stations whose radio is one TCP connection.
//!
//! LinBPQ's AXIP port can reach a peer over TCP instead of UDP: one end
//! connects (`TCP-Master`), the other listens (`TCP-Slave`), and each
//! frame crosses the stream as a KISS frame of its bytes and CRC.  Two
//! `axudp` peered that way stand in for the two ends, and a call between
//! the two ukza behind them is made as it is over UDP (ukza-mho.3).
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md).

use std::path::Path;
use std::process::Command;
use std::time::Duration;

mod support;
use support::{
    free_ports, listening, log_dir, say_and_hang_up, spawn, station, tail, wait_for_port,
    write_file,
};

/// A station on one axudp channel.
fn station_config(modem: u16, sessions: u16, callsign: &str) -> String {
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
    address url "http://127.0.0.1:{modem}"
}}
port "tcp" {{
    number 1
    modem "tw"
    channel "link"
    rate 64000
}}
"#
    )
}

#[test]
#[ignore = "ukza-mho.3"]
fn a_call_crosses_two_axudp_peered_over_tcp() {
    let dir = log_dir();
    let [stream, a_modem, b_modem, a_sessions, b_sessions] = free_ports::<5>();
    let axudp = Path::new(env!("CARGO_BIN_EXE_axudp"));
    let listen_at = format!("link=127.0.0.1:{stream}");
    let a_modem_at = format!("127.0.0.1:{a_modem}");
    let b_modem_at = format!("127.0.0.1:{b_modem}");
    let _slave = spawn(
        axudp,
        &["--listen", &a_modem_at, "--tcp-listen", &listen_at],
        &dir.join("axudp-a.log"),
    );
    wait_for_port("axudp", a_modem, Duration::from_secs(10));
    let _master = spawn(
        axudp,
        &["--listen", &b_modem_at, "--tcp-connect", &listen_at],
        &dir.join("axudp-b.log"),
    );
    wait_for_port("axudp", b_modem, Duration::from_secs(10));

    let ukza = Path::new(env!("CARGO_BIN_EXE_ukza"));
    let a_config = write_file(&dir, "a.kdl", &station_config(a_modem, a_sessions, "N7LEM"));
    let b_config = write_file(
        &dir,
        "b.kdl",
        &station_config(b_modem, b_sessions, "VK2DOT"),
    );
    let _a = spawn(ukza, &[a_config.to_str().unwrap()], &dir.join("a.log"));
    let _b = spawn(ukza, &[b_config.to_str().unwrap()], &dir.join("b.log"));
    wait_for_port("A", a_sessions, Duration::from_secs(20));
    wait_for_port("B", b_sessions, Duration::from_secs(20));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &format!("http://127.0.0.1:{a_sessions}"),
        usession::listen_request::Listen::Ax25(usession::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(say_and_hang_up(listener, "N7LEM over TCP"));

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
            &format!("http://127.0.0.1:{b_sessions}"),
            "--seconds",
            "30",
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let logs = || {
        format!(
            "axudp A:\n{}\naxudp B:\n{}\nA:\n{}\nB:\n{}",
            tail(&dir.join("axudp-a.log")),
            tail(&dir.join("axudp-b.log")),
            tail(&dir.join("a.log")),
            tail(&dir.join("b.log")),
        )
    };
    assert!(
        stdout.contains("N7LEM over TCP"),
        "the greeting did not cross:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the server finishes")
            .unwrap();
    });
}
