// SPDX-License-Identifier: MIT

//! INP3 between three ukza, over two ether channels.
//!
//! A is on 2 m, C on 70 cm, and B on both, each configured with its
//! neighbours as INP3 routes, so the interlinks are placed and
//! measured at start.  C must learn A from B's RIFs with two hops; a
//! call from C to A must complete over INP3; and when A dies, B's
//! probe must find it gone and tell C, which forgets A within 10 s.
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md), router.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use tokio_stream::StreamExt;

mod support;
use support::{
    client_at, free_ports, listening, log_dir, netrom_listen, spawn, station, tail, wait_for_port,
    write_file,
};

/// A station on the ether that does INP3, with timers a test can wait
/// for, and its neighbours as INP3 routes.  `ports` is the KDL for its
/// port blocks; `routes` for its route lines.
/// The INP3 timers every station in the test runs on, in seconds.
const RTT_INTERVAL: u64 = 2;
const RTT_TIMEOUT: u64 = 2;
const RTT_RETRIES: u64 = 1;
const NEGATIVE_DELAY: u64 = 2;
const POSITIVE_DELAY: u64 = 30;

/// How long a route may take to be learned: a probe round and the
/// positive delay before the RIF goes out, and as much again for a
/// loaded machine.
fn learn_deadline() -> Duration {
    Duration::from_secs(2 * (RTT_INTERVAL + POSITIVE_DELAY))
}

/// How long a dead node may stay known: the probe that finds it gone
/// (the interval, then a timeout per try), the negative delay before
/// the RIF that says so, and twice that again for a loaded machine.
fn forget_deadline() -> Duration {
    let probe = RTT_INTERVAL + RTT_TIMEOUT * (RTT_RETRIES + 1);
    Duration::from_secs(3 * (probe + NEGATIVE_DELAY))
}

fn ukza_config(modem: &str, sessions: u16, callsign: &str, ports: &str, routes: &str) -> String {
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

{ports}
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
        rtt-interval {RTT_INTERVAL}
        rtt-timeout {RTT_TIMEOUT}
        rtt-retries {RTT_RETRIES}
        negative-delay {NEGATIVE_DELAY}
        positive-delay {POSITIVE_DELAY}
    }}
}}
"#
    )
}

fn port(name: &str, channel: &str) -> String {
    format!(
        r#"
port "{name}" {{
    modem "tw"
    channel "{channel}"
    modulation "AFSK1200"
    framing "HDLC"
}}
"#
    )
}

#[test]
fn inp3_reaches_two_hops_and_forgets_a_node_that_dies() {
    let dir = log_dir();
    let [ether_port, a_port, b_port, c_port] = free_ports::<4>();

    let _ether = spawn(
        Path::new(env!("CARGO_BIN_EXE_ether")),
        &[
            "--listen",
            &format!("127.0.0.1:{ether_port}"),
            "--channel",
            "2m",
            "--channel",
            "70cm",
        ],
        &dir.join("ether.log"),
    );
    wait_for_port("ether", ether_port, Duration::from_secs(10));
    let modem = format!("http://127.0.0.1:{ether_port}");

    let a_config = write_file(
        &dir,
        "a.kdl",
        &ukza_config(
            &modem,
            a_port,
            "N7LEM",
            &port("vhf", "2m"),
            r#"    route "VK2DOT" port="vhf" quality=200 inp3=#true"#,
        ),
    );
    let b_config = write_file(
        &dir,
        "b.kdl",
        &ukza_config(
            &modem,
            b_port,
            "VK2DOT",
            &format!("{}{}", port("vhf", "2m"), port("uhf", "70cm")),
            "    route \"N7LEM\" port=\"vhf\" quality=200 inp3=#true\n    route \"VK3XX\" port=\"uhf\" quality=200 inp3=#true",
        ),
    );
    let c_config = write_file(
        &dir,
        "c.kdl",
        &ukza_config(
            &modem,
            c_port,
            "VK3XX",
            &port("uhf", "70cm"),
            r#"    route "VK2DOT" port="uhf" quality=200 inp3=#true"#,
        ),
    );
    let ukza = Path::new(env!("CARGO_BIN_EXE_ukza"));
    let node = |config: &Path, log: &str| spawn(ukza, &[config.to_str().unwrap()], &dir.join(log));
    let a = node(&a_config, "a.log");
    let _b = node(&b_config, "b.log");
    let _c = node(&c_config, "c.log");
    wait_for_port("ukza N7LEM", a_port, Duration::from_secs(10));
    wait_for_port("ukza VK2DOT", b_port, Duration::from_secs(10));
    wait_for_port("ukza VK3XX", c_port, Duration::from_secs(10));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let a_sessions = format!("http://127.0.0.1:{a_port}");
    let c_sessions = format!("http://127.0.0.1:{c_port}");

    // A is NODEA and C is NODEC because their listeners say so: A's
    // is the INP3 listener C calls later, so that one listener serves
    // N7LEM and there is no question of which takes the circuit.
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
    let _c_named = runtime.block_on(listening(&c_sessions, netrom_listen("VK3XX", "NODEC")));
    let logs = || {
        format!(
            "A:\n{}\nB:\n{}\nC:\n{}",
            tail(&dir.join("a.log")),
            tail(&dir.join("b.log")),
            tail(&dir.join("c.log"))
        )
    };

    // C learns N7LEM from B's RIFs: through VK2DOT, and worth what two
    // hops and the summed time say, which is less than a one-hop route.
    runtime.block_on(async {
        let mut on_c = client_at(&c_sessions).await;
        let deadline = Instant::now() + learn_deadline();
        loop {
            let routes = on_c
                .routes(usession::RoutesRequest {})
                .await
                .unwrap()
                .into_inner();
            // A NET/ROM NODES broadcast teaches these routes too, and
            // names their aliases as INP3 does, so the wait is for the
            // routes INP3 taught: only those say how many hops away
            // the destination is.
            let to_a: Vec<_> = routes
                .destinations
                .iter()
                .filter(|d| {
                    d.station == Some(station("N7LEM"))
                        && d.alias.as_ref().map(|x| x.alias.as_str()) == Some("NODEA")
                })
                .collect();
            let to_b: Vec<_> = routes
                .destinations
                .iter()
                .filter(|d| d.station == Some(station("VK2DOT")))
                .collect();
            if let (Some(a), Some(b)) = (to_a.first(), to_b.first())
                && a.hops.is_some()
                && b.hops.is_some()
            {
                assert_eq!(a.neighbour, Some(station("VK2DOT")));
                assert_eq!(a.port, "uhf", "C reaches its neighbour on its own port");
                assert!(
                    a.quality < b.quality,
                    "two hops are worth less than one: {a:?} vs {b:?}"
                );
                assert_eq!((a.hops, b.hops), (Some(2), Some(1)));
                assert!(
                    a.rtt_ms > b.rtt_ms && b.rtt_ms > Some(0),
                    "two hops take longer than one: {a:?} vs {b:?}"
                );
                break;
            }
            assert!(
                Instant::now() < deadline,
                "C never learned N7LEM over INP3: {routes:?}\n{}",
                logs()
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    });

    // A has learned C the same way before C calls, so that both ends
    // report the circuit as INP3's: each reports its own route's word.
    runtime.block_on(async {
        let mut on_a = client_at(&a_sessions).await;
        let deadline = Instant::now() + learn_deadline();
        loop {
            let routes = on_a
                .routes(usession::RoutesRequest {})
                .await
                .unwrap()
                .into_inner();
            if routes.destinations.iter().any(|d| {
                d.station == Some(station("VK3XX"))
                    && d.alias.as_ref().map(|x| x.alias.as_str()) == Some("NODEC")
            }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "A never learned VK3XX: {routes:?}\n{}",
                logs()
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    });

    // A serves N7LEM; C calls it, and the circuit is INP3's.
    let server = runtime.spawn(async move {
        let mut taken = listener.accept().await;
        assert_eq!(
            taken.established.remote,
            Some(usession::Address {
                address: Some(usession::address::Address::Station(station("VK3XX"))),
            })
        );
        assert_eq!(
            taken.established.user,
            Some(station("VK3XX-5")),
            "the operator behind the circuit"
        );
        taken.say("hello from NODEA").await;
        while let Some(Ok(_)) = taken.circuit.next().await {}
        taken.established.protocol
    });
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "N7LEM",
            "--from",
            "VK3XX-5",
            "--protocol",
            "netrom",
            "--sessions",
            &c_sessions,
            "--send",
            "hello from C",
            "--seconds",
            "8",
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("connected to N7LEM") && stderr.contains("over PROTOCOL_INP3"),
        "the call was not placed over INP3:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    assert!(
        stdout.contains("hello from NODEA"),
        "the greeting did not reach C:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    let accepted_as = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(15), server)
            .await
            .expect("the listener should finish")
            .unwrap()
    });
    assert_eq!(accepted_as, usession::Protocol::Inp3 as i32);

    // A dies.  B's probe finds it gone and tells C, which forgets it.
    drop(a);
    let gone_at = Instant::now();
    runtime.block_on(async {
        let mut on_c = client_at(&c_sessions).await;
        loop {
            let routes = on_c
                .routes(usession::RoutesRequest {})
                .await
                .unwrap()
                .into_inner();
            if !routes
                .destinations
                .iter()
                .any(|d| d.station == Some(station("N7LEM")))
            {
                break;
            }
            assert!(
                gone_at.elapsed() < forget_deadline(),
                "C still knows N7LEM {:?} after A died: {routes:?}\n{}",
                gone_at.elapsed(),
                logs()
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    });
}
