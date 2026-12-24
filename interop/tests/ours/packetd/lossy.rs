// SPDX-License-Identifier: ISC

//! A listener that says its piece and hangs up, over a channel that
//! loses frames: the greeting's first transmission is lost, and the
//! link must not come down before the retransmission is acknowledged
//! (ukza-7fy.10).
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md).

use std::time::Duration;

use interop::packetd as support;
use support::ax25_listen;
use support::{Ether, Packetd, Station, bins, hear_then_say_and_hang_up, listening, log_dir, tail};

#[test]
fn a_greeting_the_channel_loses_still_reaches_a_caller_the_listener_hung_up_on() {
    let dir = log_dir();
    let bins = bins();
    let ether =
        Ether::start_with(&bins, &dir, "ether.log", &["2m"], &["--loss", "2m=0.3", "--seed", "1"]);
    let on_ether = |callsign: &str| {
        Station::new(callsign, &ether.at).port_with("vhf", "2m", "t1 \"1s\"\nt2 \"300ms\"\nn2 20")
    };
    let a = Packetd::start(&bins, &dir, "a", &on_ether("N7LEM"));
    let b = Packetd::start(&bins, &dir, "b", &on_ether("VK2DOT"));
    let a_sessions = a.sessions.url();
    let b_sessions = b.sessions.url();

    let runtime = tokio::runtime::Runtime::new().unwrap();

    // A's service answers the caller with one line and ends its
    // stream at once.  The greeting is packetd's to deliver before
    // the link comes down, however many times the channel loses it.
    // It waits to be spoken to so that the caller is established:
    // greeting on connect is its own case, in tests/linbpq/packetd.rs.
    let listener = runtime.block_on(listening(&a_sessions, ax25_listen("N7LEM")));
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
