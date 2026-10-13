// SPDX-License-Identifier: ISC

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
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md).

use std::time::Duration;

mod support;
use support::{
    Ether, Packetd, Station, bins, hear_then_say_and_hang_up, listening, log_dir, serve_circuit,
    station, tail,
};

#[test]
fn an_ax25_call_completes_over_a_lossy_delayed_channel() {
    let dir = log_dir();
    let bins = bins();
    let ether = Ether::start_with(
        &bins,
        &dir,
        "ether.log",
        &["2m"],
        &["--loss", "2m=0.2", "--seed", "7", "--delay", "20"],
    );
    let on_ether = |callsign: &str| {
        Station::new(callsign, &ether.at).port_with("vhf", "2m", "t1 1000\nt2 300\nn2 20")
    };
    let a = Packetd::start(&bins, &dir, "a", &on_ether("N7LEM"));
    let b = Packetd::start(&bins, &dir, "b", &on_ether("VK2DOT"));
    let a_sessions = a.sessions.url();
    let b_sessions = b.sessions.url();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &a_sessions,
        packet_api::listen_request::Listen::Ax25(packet_api::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(serve_circuit(
        listener,
        "hello from N7LEM",
        "hello from the caller",
        packet_api::Protocol::Ax25,
        Some("vhf"),
        None,
    ));

    let (_, stdout, stderr) = bins.place_call(&[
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
        "60",
    ]);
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
    let dir = log_dir();
    let bins = bins();
    let ether = Ether::start_with(
        &bins,
        &dir,
        "ether.log",
        &["2m"],
        &["--loss", "2m=0.3", "--seed", "1"],
    );
    let on_ether = |callsign: &str| {
        Station::new(callsign, &ether.at).port_with("vhf", "2m", "t1 1000\nt2 300\nn2 20")
    };
    let a = Packetd::start(&bins, &dir, "a", &on_ether("N7LEM"));
    let b = Packetd::start(&bins, &dir, "b", &on_ether("VK2DOT"));
    let a_sessions = a.sessions.url();
    let b_sessions = b.sessions.url();

    let runtime = tokio::runtime::Runtime::new().unwrap();

    // A's service answers the caller with one line and ends its
    // stream at once.  The greeting is the engine's to deliver before
    // the link comes down, however many times the channel loses it.
    // It waits to be spoken to so that the caller is established:
    // greeting on connect is its own case, in tests/linbpq.rs.
    let listener = runtime.block_on(listening(
        &a_sessions,
        packet_api::listen_request::Listen::Ax25(packet_api::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(hear_then_say_and_hang_up(listener, "hello and goodbye"));

    let (_, stdout, stderr) = bins.place_call(&[
        "N7LEM",
        "--from",
        "VK2DOT",
        "--protocol",
        "ax25",
        "--port",
        "vhf",
        "--sessions",
        &b_sessions,
        // A session on an AX.25 link is offered on its first text
        // frame, so the caller speaks first here.
        "--send",
        "hello from the caller",
        "--seconds",
        "60",
    ]);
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
