// SPDX-License-Identifier: MIT

//! Every mode hears its data once and in order over a channel that
//! reorders and duplicates frames.
//!
//! The ether jitters each frame's delay by a seeded amount, so frames
//! overtake one another, and delivers a share of them twice.  On one
//! hop it is the AX.25 receive window that resequences and refuses
//! the copies before anything above sees them, so a session over
//! AX.25 at mod 8 and at mod 128 with SREJ hears exactly what the
//! listener said; NET/ROM, INP3 and ROSE ride inside those I-frames,
//! so a call in each completes with its data intact, and ROSE, which
//! resequences nothing itself, never sees a packet out of turn
//! (ukza-06x).  What NET/ROM's own transport does with frames out of
//! order and twice, for the multi-hop case, is proved sans-IO in the
//! protocol crate.  The ports declare how long the ether may hold a
//! copy, so a sender keeps its sequence numbers clear of stale copies;
//! without that, a copy of an old acknowledgment lost a window of
//! lines under load (ukza-ekp).
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md).

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

mod support;
use support::{
    ChildGuard, LogDir, client_at, free_ports, listening, log_dir, netrom_listen,
    say_lines_and_hang_up, spawn, station, tail, wait_for_port, write_file,
};

const LINES: usize = 24;
const DELAY_MS: &str = "10";
const JITTER_MS: &str = "60";
const DUPLICATE: &str = "0.25";
const SEED: &str = "11";

fn lines() -> Vec<String> {
    (1..=LINES)
        .map(|n| format!("line {n:02} of {LINES}"))
        .collect()
}

/// What the caller must print: each line as said, with the carriage
/// return `say` ends it with, nothing more and nothing twice.
fn expected() -> String {
    lines().iter().map(|line| format!("{line}\r")).collect()
}

/// An ether whose `channels` all jitter and duplicate.
fn jittery_ether(dir: &LogDir, port: u16, channels: &[&str]) -> ChildGuard {
    let listen = format!("127.0.0.1:{port}");
    let mut args = vec!["--listen", &listen, "--delay", DELAY_MS, "--seed", SEED];
    let jitters: Vec<String> = channels
        .iter()
        .map(|c| format!("{c}={JITTER_MS}"))
        .collect();
    let duplicates: Vec<String> = channels
        .iter()
        .map(|c| format!("{c}={DUPLICATE}"))
        .collect();
    for (i, channel) in channels.iter().enumerate() {
        args.extend([
            "--channel",
            channel,
            "--jitter",
            &jitters[i],
            "--duplicate",
            &duplicates[i],
        ]);
    }
    let child = spawn(
        Path::new(env!("CARGO_BIN_EXE_ether")),
        &args,
        &dir.join("ether.log"),
    );
    wait_for_port("ether", port, Duration::from_secs(10));
    child
}

fn duplicated(dir: &LogDir) -> usize {
    std::fs::read_to_string(dir.join("ether.log"))
        .unwrap_or_default()
        .matches("a frame delivered twice")
        .count()
}

fn port_block(name: &str, number: u16, channel: &str) -> String {
    format!(
        r#"
port "{name}" {{
    number {number}
    modem "tw"
    channel "{channel}"
    modulation "AFSK1200"
    framing "HDLC"
    t1 1000
    t2 300
    n2 20
    frame-lifetime 500
}}
"#
    )
}

fn station_config(modem: &str, sessions: u16, callsign: &str, rest: &str) -> String {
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
{rest}
"#
    )
}

fn netrom_block(routes: &str) -> String {
    format!(
        r#"
netrom {{
    quality 200
    broadcast-interval 1
    ttl 7
    min-quality 10
    max-destinations 200
    obsolescence-init 6
    window-size 4
{routes}
}}
"#
    )
}

fn logs(dir: &LogDir, names: &[&str]) -> String {
    names
        .iter()
        .map(|name| format!("{name}:\n{}\n", tail(&dir.join(format!("{name}.log")))))
        .collect::<Vec<_>>()
        .concat()
}

fn call(args: &[&str]) -> (String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args(args)
        .output()
        .expect("run call");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn ax25_lines(peers: &str) {
    let [ether_port, a_port, b_port] = free_ports::<3>();
    let dir = log_dir();
    let _ether = jittery_ether(&dir, ether_port, &["2m"]);
    let modem = format!("http://127.0.0.1:{ether_port}");
    let rest = format!("{}{peers}", port_block("vhf", 1, "2m"));
    let a_config = write_file(
        &dir,
        "a.kdl",
        &station_config(&modem, a_port, "N7LEM", &rest),
    );
    let b_config = write_file(
        &dir,
        "b.kdl",
        &station_config(&modem, b_port, "VK2DOT", &rest),
    );
    let ukza = Path::new(env!("CARGO_BIN_EXE_ukza"));
    let _a = spawn(ukza, &[a_config.to_str().unwrap()], &dir.join("a.log"));
    let _b = spawn(ukza, &[b_config.to_str().unwrap()], &dir.join("b.log"));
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
    let server = runtime.spawn(say_lines_and_hang_up(listener, lines()));
    let (stdout, stderr) = call(&[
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
        "120",
    ]);
    assert!(
        stderr.contains("connected to N7LEM"),
        "the call was not placed:\nstderr: {stderr}\n{}",
        logs(&dir, &["ether", "a", "b"])
    );
    assert_eq!(
        stdout,
        expected(),
        "the caller did not hear the lines once and in order:\nstderr: {stderr}\n{}",
        logs(&dir, &["ether", "a", "b"])
    );
    assert!(
        duplicated(&dir) > 0,
        "the ether duplicated nothing, so nothing was refused"
    );
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(60), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
}

#[test]
fn ax25_at_mod_8_hears_its_data_once_and_in_order_over_a_jittery_duplicating_channel() {
    ax25_lines("peers {\n    \"N7LEM\" \"v20\"\n    \"VK2DOT\" \"v20\"\n}\n");
}

#[test]
fn ax25_at_mod_128_with_srej_hears_its_data_once_and_in_order_over_a_jittery_duplicating_channel() {
    ax25_lines("");
}

async fn learned(sessions: &str, call: &str, alias: Option<&str>, within: Duration, what: &str) {
    let mut client = client_at(sessions).await;
    let deadline = Instant::now() + within;
    loop {
        let routes = client
            .routes(usession::RoutesRequest {})
            .await
            .unwrap()
            .into_inner();
        if routes.destinations.iter().any(|d| {
            d.station == Some(station(call))
                && alias.is_none_or(|a| d.alias.as_ref().map(|x| x.alias.as_str()) == Some(a))
        }) {
            return;
        }
        assert!(Instant::now() < deadline, "{what}: {routes:?}");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[test]
fn a_netrom_call_hears_its_data_once_and_in_order_over_a_jittery_duplicating_channel() {
    let [ether_port, a_port, b_port] = free_ports::<3>();
    let dir = log_dir();
    let _ether = jittery_ether(&dir, ether_port, &["2m"]);
    let modem = format!("http://127.0.0.1:{ether_port}");
    let rest = format!("{}{}", port_block("vhf", 1, "2m"), netrom_block(""));
    let a_config = write_file(
        &dir,
        "a.kdl",
        &station_config(&modem, a_port, "N7LEM", &rest),
    );
    let b_config = write_file(
        &dir,
        "b.kdl",
        &station_config(&modem, b_port, "VK2DOT", &rest),
    );
    let ukza = Path::new(env!("CARGO_BIN_EXE_ukza"));
    let _a = spawn(ukza, &[a_config.to_str().unwrap()], &dir.join("a.log"));
    let _b = spawn(ukza, &[b_config.to_str().unwrap()], &dir.join("b.log"));
    wait_for_port("A", a_port, Duration::from_secs(10));
    wait_for_port("B", b_port, Duration::from_secs(10));
    let a_sessions = format!("http://127.0.0.1:{a_port}");
    let b_sessions = format!("http://127.0.0.1:{b_port}");

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&a_sessions, netrom_listen("N7LEM", "NODEA")));
    runtime.block_on(learned(
        &b_sessions,
        "N7LEM",
        Some("NODEA"),
        Duration::from_secs(30),
        "B never learned NODEA",
    ));
    let server = runtime.spawn(say_lines_and_hang_up(listener, lines()));
    let (stdout, stderr) = call(&[
        "N7LEM",
        "--from",
        "VK2DOT-5",
        "--protocol",
        "netrom",
        "--sessions",
        &b_sessions,
        "--send",
        "hello from the caller",
        "--seconds",
        "120",
    ]);
    assert!(
        stderr.contains("connected to N7LEM"),
        "the call was not placed:\nstderr: {stderr}\n{}",
        logs(&dir, &["ether", "a", "b"])
    );
    assert_eq!(
        stdout,
        expected(),
        "the caller did not hear the lines once and in order:\nstderr: {stderr}\n{}",
        logs(&dir, &["ether", "a", "b"])
    );
    assert!(duplicated(&dir) > 0, "the ether duplicated nothing");
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(60), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
}

#[test]
fn an_inp3_call_two_hops_away_hears_its_data_once_and_in_order_over_jittery_duplicating_channels() {
    let [ether_port, a_port, b_port, c_port] = free_ports::<4>();
    let dir = log_dir();
    let _ether = jittery_ether(&dir, ether_port, &["2m", "70cm"]);
    let modem = format!("http://127.0.0.1:{ether_port}");
    let inp3 = |routes: &str| {
        format!(
            r#"
netrom {{
    quality 200
    broadcast-interval 3600
    ttl 7
    min-quality 10
    max-destinations 200
    obsolescence-init 6
    window-size 4
{routes}
    inp3 {{
        max-hops 4
        max-rtt 90
        rtt-interval 2
        rtt-timeout 2
        rtt-retries 1
        negative-delay 2
        positive-delay 30
    }}
}}
"#
        )
    };
    let a_rest = format!(
        "{}{}",
        port_block("vhf", 1, "2m"),
        inp3(r#"    route "VK2DOT" port=1 quality=200 inp3=#true"#)
    );
    let b_rest = format!(
        "{}{}{}",
        port_block("vhf", 1, "2m"),
        port_block("uhf", 2, "70cm"),
        inp3(
            "    route \"N7LEM\" port=1 quality=200 inp3=#true\n    route \"VK3XX\" port=2 quality=200 inp3=#true"
        )
    );
    let c_rest = format!(
        "{}{}",
        port_block("uhf", 1, "70cm"),
        inp3(r#"    route "VK2DOT" port=1 quality=200 inp3=#true"#)
    );
    let a_config = write_file(
        &dir,
        "a.kdl",
        &station_config(&modem, a_port, "N7LEM", &a_rest),
    );
    let b_config = write_file(
        &dir,
        "b.kdl",
        &station_config(&modem, b_port, "VK2DOT", &b_rest),
    );
    let c_config = write_file(
        &dir,
        "c.kdl",
        &station_config(&modem, c_port, "VK3XX", &c_rest),
    );
    let ukza = Path::new(env!("CARGO_BIN_EXE_ukza"));
    let _a = spawn(ukza, &[a_config.to_str().unwrap()], &dir.join("a.log"));
    let _b = spawn(ukza, &[b_config.to_str().unwrap()], &dir.join("b.log"));
    let _c = spawn(ukza, &[c_config.to_str().unwrap()], &dir.join("c.log"));
    wait_for_port("A", a_port, Duration::from_secs(10));
    wait_for_port("B", b_port, Duration::from_secs(10));
    wait_for_port("C", c_port, Duration::from_secs(10));
    let a_sessions = format!("http://127.0.0.1:{a_port}");
    let c_sessions = format!("http://127.0.0.1:{c_port}");

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &a_sessions,
        usession::listen_request::Listen::Inp3(usession::Inp3Listen {
            station: Some(station("N7LEM")),
            advertise: vec![usession::Advertisement {
                alias: Some(usession::Alias {
                    alias: "NODEA".into(),
                }),
                quality: 255,
            }],
        }),
    ));
    runtime.block_on(learned(
        &c_sessions,
        "N7LEM",
        Some("NODEA"),
        Duration::from_secs(2 * (2 + 30)),
        "C never learned NODEA over INP3",
    ));
    let server = runtime.spawn(say_lines_and_hang_up(listener, lines()));
    let (stdout, stderr) = call(&[
        "N7LEM",
        "--from",
        "VK3XX-5",
        "--protocol",
        "netrom",
        "--sessions",
        &c_sessions,
        "--send",
        "hello from the caller",
        "--seconds",
        "120",
    ]);
    assert!(
        stderr.contains("connected to N7LEM"),
        "the call was not placed:\nstderr: {stderr}\n{}",
        logs(&dir, &["ether", "a", "b", "c"])
    );
    assert_eq!(
        stdout,
        expected(),
        "the caller did not hear the lines once and in order:\nstderr: {stderr}\n{}",
        logs(&dir, &["ether", "a", "b", "c"])
    );
    assert!(duplicated(&dir) > 0, "the ether duplicated nothing");
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(60), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
}

#[test]
fn a_rose_call_hears_its_data_once_and_in_order_over_a_jittery_duplicating_channel() {
    let [ether_port, a_port, b_port] = free_ports::<3>();
    let dir = log_dir();
    let _ether = jittery_ether(&dir, ether_port, &["2m"]);
    let modem = format!("http://127.0.0.1:{ether_port}");
    let rose = |address: &str, other: &str, other_address: &str| {
        format!(
            "{}\nrose {{\n    address \"{address}\"\n    max-calls 50\n    route \"{other_address}\" via=\"{other}\" port=1\n}}\n",
            port_block("vhf", 1, "2m")
        )
    };
    let a_config = write_file(
        &dir,
        "a.kdl",
        &station_config(
            &modem,
            a_port,
            "N7LEM",
            &rose("2080000001", "VK2DOT", "2080000002"),
        ),
    );
    let b_config = write_file(
        &dir,
        "b.kdl",
        &station_config(
            &modem,
            b_port,
            "VK2DOT",
            &rose("2080000002", "N7LEM", "2080000001"),
        ),
    );
    let ukza = Path::new(env!("CARGO_BIN_EXE_ukza"));
    let _a = spawn(ukza, &[a_config.to_str().unwrap()], &dir.join("a.log"));
    let _b = spawn(ukza, &[b_config.to_str().unwrap()], &dir.join("b.log"));
    wait_for_port("A", a_port, Duration::from_secs(10));
    wait_for_port("B", b_port, Duration::from_secs(10));
    let a_sessions = format!("http://127.0.0.1:{a_port}");
    let b_sessions = format!("http://127.0.0.1:{b_port}");

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &a_sessions,
        usession::listen_request::Listen::Rose(usession::RoseListen { address: None }),
    ));
    let server = runtime.spawn(say_lines_and_hang_up(listener, lines()));
    let (stdout, stderr) = call(&[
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
        "120",
    ]);
    assert!(
        stderr.contains("connected to 2080000001") && stderr.contains("over PROTOCOL_ROSE"),
        "the call was not placed over ROSE:\nstderr: {stderr}\n{}",
        logs(&dir, &["ether", "a", "b"])
    );
    assert_eq!(
        stdout,
        expected(),
        "the caller did not hear the lines once and in order:\nstderr: {stderr}\n{}",
        logs(&dir, &["ether", "a", "b"])
    );
    assert!(duplicated(&dir) > 0, "the ether duplicated nothing");
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(60), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
}
