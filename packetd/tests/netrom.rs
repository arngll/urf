// SPDX-License-Identifier: MIT

//! A NET/ROM circuit between two ukza, over the ether.
//!
//! Two ukza share one `ether` channel, a modem with no radio in it.
//! Each does NET/ROM.  The test serves N7LEM over NET/ROM on the
//! first, as a session daemon would, and places a call from the
//! second with ukza's `call --protocol netrom`: the second must learn
//! N7LEM from the first's NODES, the call must reach the listener on
//! the first, and what the listener says must come back to the
//! caller.  A plain AX.25 call on the circuit's link is refused, and
//! a station that is not a neighbour, calling the node over AX.25, is
//! greeted before it speaks.
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md), router.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

mod support;
use support::{
    ChildGuard, LogDir, client_at, free_ports, listening, log_dir, netrom_listen, say_and_hang_up,
    serve_netrom, spawn, station, tail, wait_for_port, write_file,
};

/// A ukza station on the ether's 2m channel that does NET/ROM, with
/// NODES every second so a test need not wait an hour.
fn ukza_config(modem: &str, sessions: u16, callsign: &str) -> String {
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

netrom {{
    quality 200
    broadcast-interval 1
    ttl 7
    min-quality 10
    max-destinations 200
    obsolescence-init 6
    window-size 4
}}
"#
    )
}

/// The ether and the two nodes on it, N7LEM and VK2DOT, once VK2DOT
/// has learned N7LEM from its NODES.  The guards stay until the test
/// ends, which is what stops the processes.
struct Nodes {
    dir: LogDir,
    _ether: ChildGuard,
    _a: ChildGuard,
    _b: ChildGuard,
    runtime: tokio::runtime::Runtime,
    a_sessions: String,
    b_sessions: String,
}

fn nodes() -> Nodes {
    let dir = log_dir();
    let [ether_port, a_port, b_port] = free_ports::<3>();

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
    let a_config = write_file(&dir, "a.kdl", &ukza_config(&modem, a_port, "N7LEM"));
    let b_config = write_file(&dir, "b.kdl", &ukza_config(&modem, b_port, "VK2DOT"));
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
    wait_for_port("ukza N7LEM", a_port, Duration::from_secs(10));
    wait_for_port("ukza VK2DOT", b_port, Duration::from_secs(10));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let a_sessions = format!("http://127.0.0.1:{a_port}");
    let b_sessions = format!("http://127.0.0.1:{b_port}");

    // B learns N7LEM from A's NODES within a few intervals.
    runtime.block_on(async {
        let mut on_b = client_at(&b_sessions).await;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let routes = on_b
                .routes(usession::RoutesRequest {})
                .await
                .unwrap()
                .into_inner();
            if routes
                .destinations
                .iter()
                .any(|d| d.station == Some(station("N7LEM")))
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "B never learned N7LEM: {routes:?}"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });
    Nodes {
        dir,
        _ether,
        _a,
        _b,
        runtime,
        a_sessions,
        b_sessions,
    }
}

#[test]
fn a_netrom_call_between_two_ukza_reaches_the_listener_and_answers() {
    let nodes = nodes();
    let (dir, runtime, a_sessions, b_sessions) = (
        &nodes.dir,
        &nodes.runtime,
        &nodes.a_sessions,
        &nodes.b_sessions,
    );

    // A serves N7LEM over NET/ROM, answering the circuit with a greeting.
    let listener = runtime.block_on(listening(a_sessions, netrom_listen("N7LEM", "NODEA")));
    let server = runtime.spawn(serve_netrom(listener, "hello from NODEA", "VK2DOT-5"));

    // The call from B, over NET/ROM.
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "N7LEM",
            "--from",
            "VK2DOT-5",
            "--protocol",
            "netrom",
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
        stderr.contains("connected to N7LEM"),
        "the call was not placed:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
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

    // A plain AX.25 call on the same link is refused: the link carries
    // NET/ROM, LinBPQ drops text on such a link, and nothing on it
    // would tell the far end a session had joined.
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "N7LEM",
            "--from",
            "VK2DOT",
            "--sessions",
            b_sessions,
            "--send",
            "over ax25",
            "--seconds",
            "5",
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains(
            "FAILURE_REASON_ALREADY_LINKED: the link to that station is an internode link"
        ),
        "the AX.25 call on the internode link was not refused:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );
}

/// KZ2X is nobody's neighbour.  Calling N7LEM over AX.25, where NET/ROM
/// runs and a text service listens, it is greeted before it says
/// anything, as LinBPQ sends its connect text to any caller but a
/// node it knows.
#[test]
#[ignore = "ukza-aoo.4"]
fn a_link_to_the_node_from_a_station_that_is_not_a_neighbour_is_greeted_before_it_speaks() {
    let nodes = nodes();
    let (dir, runtime) = (&nodes.dir, &nodes.runtime);

    let listener = runtime.block_on(listening(
        &nodes.a_sessions,
        usession::listen_request::Listen::Ax25(usession::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(say_and_hang_up(listener, "hello from N7LEM"));

    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "N7LEM",
            "--from",
            "KZ2X",
            "--protocol",
            "ax25",
            "--port",
            "1",
            "--sessions",
            &nodes.b_sessions,
            "--seconds",
            "5",
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stdout.contains("hello from N7LEM"),
        "the caller was not greeted before it spoke:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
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
