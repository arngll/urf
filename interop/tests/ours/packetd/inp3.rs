// SPDX-License-Identifier: ISC

//! INP3 between three packetd, over two ether channels.
//!
//! A is on 2 m, C on 70 cm, and B on both, each configured with its
//! neighbors as INP3 routes, so the interlinks are placed and
//! measured at start.  C must learn A from B's RIFs with two hops; a
//! call from C to A must complete over INP3; and when A dies, B's
//! probe must find it gone and tell C, which forgets A within 10 s.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md), router.

use std::path::Path;
use std::time::{Duration, Instant};

use urf::types::netrom::routing::{Destination, Word};

use interop::packetd as support;
use support::{
    Address, Ether, Inp3, Netrom, Packetd, Station, bins, client_at, listening, log_dir,
    netrom_listen, node_answering, plain, port_named, station, tail, until_async,
};

/// A station on the ether that does INP3, with timers a test can wait
/// for, and its neighbors as INP3 routes.  `ports` is the KDL for its
/// port blocks; `routes` for its route lines.
/// The INP3 timers every station in the test runs on, in seconds.
const TIMERS: Inp3 = Inp3::FAST;

/// How long a route may take to be learned: a probe round and the
/// positive delay before the RIF goes out, and as much again for a
/// loaded machine.
fn learn_deadline() -> Duration {
    Duration::from_secs(2 * (TIMERS.rtt_interval + TIMERS.positive_delay))
}

/// How long a dead node may stay known: the probe that finds it gone
/// (the interval, then a timeout per try), the negative delay before
/// the RIF that says so, and twice that again for a loaded machine.
fn forget_deadline() -> Duration {
    let probe = TIMERS.rtt_interval + TIMERS.rtt_timeout * (TIMERS.rtt_retries + 1);
    Duration::from_secs(3 * (probe + TIMERS.negative_delay))
}

/// A node with these `routes`, running INP3 at the test's pace; its
/// ports are the caller's to add.
fn inp3(d: &Destination) -> Option<(u8, Duration)> {
    match d.word {
        Word::Inp3 { hops, rtt } => Some((hops, rtt)),
        Word::Netrom { .. } => None,
    }
}

fn node_station(callsign: &str, modem: &Address, routes: &str) -> Station {
    let station = routes.lines().fold(Station::new(callsign, modem), Station::netrom_route);
    station.block(&Netrom::every(3600).inp3(TIMERS).kdl())
}

fn inp3_lines(log: &Path) -> String {
    plain(&std::fs::read_to_string(log).unwrap_or_default())
        .lines()
        .filter(|line| line.contains("INP3") || line.contains("RIF"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn inp3_reaches_two_hops_and_forgets_a_node_that_dies() {
    let dir = log_dir();
    let bins = bins();
    let ether = Ether::start(&bins, &dir, &["2m", "70cm"]);
    let a = Packetd::start(
        &bins,
        &dir,
        "a",
        &node_station(
            "N7LEM",
            &ether.at,
            r#"    route "VK2DOT" port="vhf" quality=200 inp3=#true"#,
        )
        .port("vhf", "2m"),
    );
    let b = Packetd::start(
        &bins,
        &dir,
        "b",
        &node_station(
            "VK2DOT",
            &ether.at,
            "    route \"N7LEM\" port=\"vhf\" quality=200 inp3=#true\n    route \"VK3XX\" port=\"uhf\" quality=200 inp3=#true",
        )
        .port("vhf", "2m")
        .port("uhf", "70cm"),
    );
    let c = Packetd::start(
        &bins,
        &dir,
        "c",
        &node_station(
            "VK3XX",
            &ether.at,
            r#"    route "VK2DOT" port="uhf" quality=200 inp3=#true"#,
        )
        .port("uhf", "70cm"),
    );

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let a_sessions = a.sessions.url();
    let c_sessions = c.sessions.url();

    // A is NODEA and C is NODEC because their listeners say so: A's
    // is the INP3 listener C calls later, so that one listener serves
    // N7LEM and there is no question of which takes the circuit.
    let listener = runtime.block_on(listening(&a_sessions, netrom_listen("N7LEM", "NODEA")));
    let _c_named = runtime.block_on(listening(&c_sessions, netrom_listen("VK3XX", "NODEC")));
    // The middle node answers at its callsign, as a session daemon's
    // node would, or it tells no RIFs (ukza-4y8).
    let _b_node = runtime.block_on(node_answering(&b.sessions.url(), "VK2DOT"));
    let logs = || {
        ["A", "B", "C"]
            .iter()
            .map(|node| {
                let log = dir.join(format!("{}.log", node.to_lowercase()));
                format!(
                    "{node}'s INP3 and RIF lines:\n{}\n{node}'s last lines:\n{}",
                    inp3_lines(&log),
                    tail(&log)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    // C learns N7LEM from B's RIFs: through VK2DOT, and worth what two
    // hops and the summed time say, which is less than a one-hop route.
    runtime.block_on(async {
        let on_c = client_at(&c_sessions).await;
        // A NET/ROM NODES broadcast teaches these routes too, and
        // names their aliases as INP3 does, so the wait is for the
        // routes INP3 taught: only those say how many hops away the
        // destination is.
        let (a, b) = until_async(
            learn_deadline(),
            |routes| format!("C never learned N7LEM over INP3: {routes:?}\n{}", logs()),
            async || {
                let routes = on_c.routes().await.unwrap();
                let to_a = routes.destinations.iter().find(|d| {
                    d.station == station("N7LEM")
                        && d.aliases.iter().any(|alias| alias.to_string() == "NODEA")
                });
                let to_b = routes.destinations.iter().find(|d| d.station == station("VK2DOT"));
                match (to_a, to_b) {
                    (Some(a), Some(b)) if inp3(a).is_some() && inp3(b).is_some() => {
                        Ok((a.clone(), b.clone()))
                    }
                    _ => Err(routes),
                }
            },
        )
        .await;
        assert_eq!(a.neighbor, station("VK2DOT"));
        assert_eq!(a.port, port_named("uhf"), "C reaches its neighbor on its own port");
        assert!(a.quality < b.quality, "two hops are worth less than one: {a:?} vs {b:?}");
        let ((a_hops, a_trip), (b_hops, b_trip)) = (inp3(&a).unwrap(), inp3(&b).unwrap());
        assert_eq!((a_hops, b_hops), (2, 1));
        assert!(
            a_trip > b_trip && b_trip > Duration::ZERO,
            "two hops take longer than one: {a:?} vs {b:?}"
        );
    });

    // A has learned C the same way before C calls, so that both ends
    // report the circuit as INP3's: each reports its own route's word.
    runtime.block_on(async {
        let on_a = client_at(&a_sessions).await;
        until_async(
            learn_deadline(),
            |routes| format!("A never learned VK3XX: {routes:?}\n{}", logs()),
            async || {
                let routes = on_a.routes().await.unwrap();
                routes
                    .destinations
                    .iter()
                    .any(|d| {
                        d.station == station("VK3XX")
                            && d.aliases.iter().any(|alias| alias.to_string() == "NODEC")
                    })
                    .then_some(())
                    .ok_or(routes)
            },
        )
        .await;
    });

    // A serves N7LEM; C calls it, and the circuit is INP3's.
    let server = runtime.spawn(async move {
        let mut taken = listener.accept().await;
        assert_eq!(taken.remote(), station("VK3XX"));
        assert_eq!(taken.user(), Some(station("VK3XX-5")), "the operator behind the circuit");
        taken.say("hello from NODEA").await;
        taken.read_to_end().await;
    });
    let (_, stdout, stderr) = bins.place_call(&[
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
    ]);
    assert!(
        stderr.contains("connected to N7LEM"),
        "the call was not placed:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    assert!(
        stdout.contains("hello from NODEA"),
        "the greeting did not reach C:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(15), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });

    // A dies.  B's probe finds it gone and tells C, which forgets it.
    drop(a);
    let gone_at = Instant::now();
    runtime.block_on(async {
        let on_c = client_at(&c_sessions).await;
        loop {
            let routes = on_c.routes().await.unwrap();
            if !routes.destinations.iter().any(|d| d.station == station("N7LEM")) {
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
