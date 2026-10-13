// SPDX-License-Identifier: ISC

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
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md).

use std::path::Path;
use std::time::Duration;

mod support;
use support::{
    Ether, LogDir, Packetd, Station, bins, client_at, listening, log_dir, netrom_listen,
    node_answering, say_lines_and_hang_up, station, tail, until_async,
};
use testkit::packetd::Bins;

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
fn jittery_ether(bins: &Bins, dir: &Path, channels: &[&str]) -> Ether {
    let mut extra = vec![
        "--delay".to_owned(),
        DELAY_MS.to_owned(),
        "--seed".to_owned(),
        SEED.to_owned(),
    ];
    for channel in channels {
        extra.extend([
            "--jitter".to_owned(),
            format!("{channel}={JITTER_MS}"),
            "--duplicate".to_owned(),
            format!("{channel}={DUPLICATE}"),
        ]);
    }
    let extra: Vec<&str> = extra.iter().map(String::as_str).collect();
    Ether::start_with(bins, dir, "ether.log", channels, &extra)
}

fn duplicated(dir: &LogDir) -> usize {
    std::fs::read_to_string(dir.join("ether.log"))
        .unwrap_or_default()
        .matches("a frame delivered twice")
        .count()
}

/// The timers every port here runs: short, so a lost frame is
/// retried within the test.
const PORT_TIMERS: &str = "t1 1000\nt2 300\nn2 20\nframe-lifetime 500";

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

fn ax25_lines(peers: &str) {
    let dir = log_dir();
    let bins = bins();
    let ether = jittery_ether(&bins, &dir, &["2m"]);
    let on_ether = |callsign: &str| {
        Station::new(callsign, &ether.at)
            .port_with("vhf", "2m", PORT_TIMERS)
            .block(peers)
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
    let server = runtime.spawn(say_lines_and_hang_up(listener, lines()));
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
    until_async(
        within,
        |routes| format!("{what}: {routes:?}"),
        async || {
            let routes = client
                .routes(packet_api::RoutesRequest {})
                .await
                .unwrap()
                .into_inner();
            routes
                .destinations
                .iter()
                .any(|d| {
                    d.station == Some(station(call))
                        && alias
                            .is_none_or(|a| d.alias.as_ref().map(|x| x.alias.as_str()) == Some(a))
                })
                .then_some(())
                .ok_or(routes)
        },
    )
    .await;
}

#[test]
fn a_netrom_call_hears_its_data_once_and_in_order_over_a_jittery_duplicating_channel() {
    let dir = log_dir();
    let bins = bins();
    let ether = jittery_ether(&bins, &dir, &["2m"]);
    let on_ether = |callsign: &str| {
        Station::new(callsign, &ether.at)
            .port_with("vhf", "2m", PORT_TIMERS)
            .block(&netrom_block(""))
    };
    let a = Packetd::start(&bins, &dir, "a", &on_ether("N7LEM"));
    let b = Packetd::start(&bins, &dir, "b", &on_ether("VK2DOT"));
    let a_sessions = a.sessions.url();
    let b_sessions = b.sessions.url();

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
    let (_, stdout, stderr) = bins.place_call(&[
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
    let dir = log_dir();
    let bins = bins();
    let ether = jittery_ether(&bins, &dir, &["2m", "70cm"]);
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
    let a = Packetd::start(
        &bins,
        &dir,
        "a",
        &Station::new("N7LEM", &ether.at)
            .port_with("vhf", "2m", PORT_TIMERS)
            .block(&inp3(
                r#"    route "VK2DOT" port="vhf" quality=200 inp3=#true"#,
            )),
    );
    let b = Packetd::start(
        &bins,
        &dir,
        "b",
        &Station::new("VK2DOT", &ether.at)
            .port_with("vhf", "2m", PORT_TIMERS)
            .port_with("uhf", "70cm", PORT_TIMERS)
            .block(&inp3(
                "    route \"N7LEM\" port=\"vhf\" quality=200 inp3=#true\n    route \"VK3XX\" port=\"uhf\" quality=200 inp3=#true",
            )),
    );
    let c = Packetd::start(
        &bins,
        &dir,
        "c",
        &Station::new("VK3XX", &ether.at)
            .port_with("uhf", "70cm", PORT_TIMERS)
            .block(&inp3(
                r#"    route "VK2DOT" port="uhf" quality=200 inp3=#true"#,
            )),
    );
    let a_sessions = a.sessions.url();
    let c_sessions = c.sessions.url();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    // The middle node and C's answer at their callsigns, as a session
    // daemon's node would, or they announce nothing (ukza-4y8).
    let _b_node = runtime.block_on(node_answering(&b.sessions.url(), "VK2DOT"));
    let _c_node = runtime.block_on(node_answering(&c_sessions, "VK3XX"));
    let listener = runtime.block_on(listening(
        &a_sessions,
        packet_api::listen_request::Listen::Inp3(packet_api::Inp3Listen {
            station: Some(station("N7LEM")),
            advertise: vec![packet_api::Advertisement {
                alias: Some(packet_api::Alias {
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
    let (_, stdout, stderr) = bins.place_call(&[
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
    let dir = log_dir();
    let bins = bins();
    let ether = jittery_ether(&bins, &dir, &["2m"]);
    let rose = |callsign: &str, address: &str, other: &str, other_address: &str| {
        Station::new(callsign, &ether.at)
            .port_with("vhf", "2m", PORT_TIMERS)
            .block(&format!(
                "rose {{\n    address \"{address}\"\n    max-calls 50\n    route \"{other_address}\" via=\"{other}\" port=\"vhf\"\n}}\n"
            ))
    };
    let a = Packetd::start(
        &bins,
        &dir,
        "a",
        &rose("N7LEM", "2080000001", "VK2DOT", "2080000002"),
    );
    let b = Packetd::start(
        &bins,
        &dir,
        "b",
        &rose("VK2DOT", "2080000002", "N7LEM", "2080000001"),
    );
    let a_sessions = a.sessions.url();
    let b_sessions = b.sessions.url();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &a_sessions,
        packet_api::listen_request::Listen::Rose(packet_api::RoseListen { address: None }),
    ));
    let server = runtime.spawn(say_lines_and_hang_up(listener, lines()));
    let (_, stdout, stderr) = bins.place_call(&[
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
