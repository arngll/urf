// SPDX-License-Identifier: MIT

//! A call completes over a channel that loses frames and delays them.
//!
//! The ether loses a fifth of what each station transmits, decided by
//! a seed so the run repeats, and delivers the rest 20 ms late; AX.25's
//! retransmission must still complete B's call to A and bring A's
//! greeting back, within the minute the caller allows.
//!
//! A listener that says its piece and hangs up is the same story from
//! the other side: the greeting's first transmission is lost, and the
//! link must not come down before the retransmission is acknowledged
//! (ukza-7fy.10).
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md).

use std::path::Path;
use std::process::Command;
use std::time::Duration;

mod support;
use support::{
    free_ports, hear_then_say_and_hang_up, listening, log_dir, serve_circuit, spawn, station, tail,
    wait_for_port, write_file,
};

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
    t1 1000
    t2 300
    n2 20
}}
"#
    )
}

#[test]
fn an_ax25_call_completes_over_a_lossy_delayed_channel() {
    let [ether_port, a_port, b_port] = free_ports::<3>();
    let dir = log_dir();

    let _ether = spawn(
        Path::new(env!("CARGO_BIN_EXE_ether")),
        &[
            "--listen",
            &format!("127.0.0.1:{ether_port}"),
            "--channel",
            "2m",
            "--loss",
            "2m=0.2",
            "--seed",
            "7",
            "--delay",
            "20",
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
        "hello from N7LEM",
        usession::Protocol::Ax25,
        Some(1),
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
            "1",
            "--sessions",
            &b_sessions,
            "--send",
            "hello from the caller",
            "--seconds",
            "60",
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("connected to N7LEM"),
        "the call was not placed:\nstdout: {stdout}\nstderr: {stderr}\nether:\n{}\nA:\n{}\nB:\n{}",
        tail(&dir.join("ether.log")),
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );
    assert!(
        stdout.contains("hello from N7LEM"),
        "the greeting did not reach the caller:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );
    let lost = std::fs::read_to_string(dir.join("ether.log"))
        .unwrap_or_default()
        .matches("a frame lost on the air")
        .count();
    assert!(lost > 0, "the ether lost nothing, so nothing was retried");
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(180), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
}

#[test]
fn a_greeting_the_channel_loses_still_reaches_a_caller_the_listener_hung_up_on() {
    let [ether_port, a_port, b_port] = free_ports::<3>();
    let dir = log_dir();

    let _ether = spawn(
        Path::new(env!("CARGO_BIN_EXE_ether")),
        &[
            "--listen",
            &format!("127.0.0.1:{ether_port}"),
            "--channel",
            "2m",
            "--loss",
            "2m=0.3",
            "--seed",
            "1",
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
    let a_sessions = format!("http://127.0.0.1:{a_port}");
    let b_sessions = format!("http://127.0.0.1:{b_port}");

    let runtime = tokio::runtime::Runtime::new().unwrap();

    // A's service answers the caller with one line and ends its
    // stream at once.  The greeting is the engine's to deliver before
    // the link comes down, however many times the channel loses it.
    // It waits to be spoken to so that the caller is established:
    // greeting on connect is its own case, in tests/linbpq.rs.
    let listener = runtime.block_on(listening(
        &a_sessions,
        usession::listen_request::Listen::Ax25(usession::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(hear_then_say_and_hang_up(listener, "hello and goodbye"));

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
            &b_sessions,
            // A session on an AX.25 link is offered on its first text
            // frame, so the caller speaks first here.
            "--send",
            "hello from the caller",
            "--seconds",
            "60",
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stdout.contains("hello and goodbye"),
        "a greeting the listener hung up after did not reach the caller:\nstdout: {stdout}\nstderr: {stderr}\nether:\n{}\nA:\n{}\nB:\n{}",
        tail(&dir.join("ether.log")),
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(60), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
}
