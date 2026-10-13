// SPDX-License-Identifier: ISC

//! A NET/ROM circuit between two packetd, over the ether.
//!
//! Two packetd share one `ether` channel, a modem with no radio in it.
//! Each does NET/ROM.  The test serves N7LEM over NET/ROM on the
//! first, as a session daemon would, and places a call from the
//! second with packetd's `call --protocol netrom`: the second must learn
//! N7LEM from the first's NODES, the call must reach the listener on
//! the first, and what the listener says must come back to the
//! caller.  A plain AX.25 call on the circuit's link is refused, and
//! a station that is not a neighbor, calling the node over AX.25, is
//! greeted before it speaks.
//!
//! A third station on a second channel makes a chain, where the far
//! node is reachable only through the middle one: what NODES says of
//! a destination a neighbor learned elsewhere must be taken, and a
//! circuit must cross both hops.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md), router.

use std::time::Duration;

mod support;
use support::{
    Address, Ether, LogDir, Packetd, Station, bins, client_at, listening, log_dir, netrom_listen,
    node_answering, say_and_hang_up, serve_netrom, station, tail, until_async,
};

/// A packetd station that does NET/ROM on the given ports, with NODES
/// every second so a test need not wait an hour.
///
/// The interval is also what `obsolescence-init` counts, so a station
/// that broadcasts every second forgets an unrefreshed route in six.
/// Every station here broadcasts at the same rate, so each refreshes
/// what the others learned of it long before that runs out.
fn node_station(callsign: &str, modem: &Address) -> Station {
    Station::new(callsign, modem).block(
        "netrom {\n    quality 200\n    broadcast-interval 1\n    ttl 7\n    min-quality 10\n    max-destinations 200\n    obsolescence-init 6\n    window-size 4\n}\n",
    )
}

/// A node on the 2 m port, which every station here but VK3XX is on.
fn vhf_node(callsign: &str, modem: &Address) -> Station {
    node_station(callsign, modem).port("vhf", "2m")
}

/// The ether and the two nodes on it, N7LEM and VK2DOT, once VK2DOT
/// has learned N7LEM from its NODES.  The guards stay until the test
/// ends, which is what stops the processes.
struct Nodes {
    dir: LogDir,
    _ether: Ether,
    _a: Packetd,
    _b: Packetd,
    runtime: tokio::runtime::Runtime,
    a_sessions: String,
    b_sessions: String,
    /// A's node, serving N7LEM as NODEA, for a test to take.
    a_node: Option<support::Listening>,
    _b_node: support::Listening,
}

fn nodes() -> Nodes {
    let dir = log_dir();
    let bins = bins();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let a = Packetd::start(&bins, &dir, "a", &vhf_node("N7LEM", &ether.at));
    let b = Packetd::start(&bins, &dir, "b", &vhf_node("VK2DOT", &ether.at));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let a_sessions = a.sessions.url();
    let b_sessions = b.sessions.url();

    // Each node answers at its callsign, as a session daemon's node
    // would, or it announces nothing (ukza-4y8).
    let a_node = runtime.block_on(listening(&a_sessions, netrom_listen("N7LEM", "NODEA")));
    let b_node = runtime.block_on(node_answering(&b_sessions, "VK2DOT"));

    // B learns N7LEM from A's NODES within a few intervals.
    runtime.block_on(async {
        let mut on_b = client_at(&b_sessions).await;
        until_async(
            Duration::from_secs(20),
            |routes| format!("B never learned N7LEM: {routes:?}"),
            async || {
                let routes = on_b
                    .routes(packet_api::RoutesRequest {})
                    .await
                    .unwrap()
                    .into_inner();
                routes
                    .destinations
                    .iter()
                    .any(|d| d.station == Some(station("N7LEM")))
                    .then_some(())
                    .ok_or(routes)
            },
        )
        .await;
    });
    Nodes {
        dir,
        _ether: ether,
        _a: a,
        _b: b,
        runtime,
        a_sessions,
        b_sessions,
        a_node: Some(a_node),
        _b_node: b_node,
    }
}

#[test]
fn a_netrom_call_between_two_packetd_reaches_the_listener_and_answers() {
    let mut nodes = nodes();
    let (dir, runtime, b_sessions) = (&nodes.dir, &nodes.runtime, &nodes.b_sessions);

    // A serves N7LEM over NET/ROM, answering the circuit with a greeting.
    let listener = nodes.a_node.take().expect("A's node");
    let server = runtime.spawn(serve_netrom(
        listener,
        "hello from NODEA",
        "hello from the caller",
        "vhf",
        "VK2DOT-5",
    ));

    // The call from B, over NET/ROM.
    let (_, stdout, stderr) = bins().place_call(&[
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
    ]);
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

    // A plain AX.25 call on the same link is refused: NET/ROM is on it,
    // LinBPQ drops text on such a link, and nothing on the link
    // would tell the far end a session had joined.
    let (_, stdout, stderr) = bins().place_call(&[
        "N7LEM",
        "--from",
        "VK2DOT",
        "--sessions",
        b_sessions,
        "--send",
        "over ax25",
        "--seconds",
        "5",
    ]);
    assert!(
        stderr.contains(
            "FAILURE_REASON_ALREADY_LINKED: the link to that station is an internode link"
        ),
        "the AX.25 call on the internode link was not refused:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );
}

/// KZ2X is nobody's neighbor.  Calling N7LEM over AX.25, where NET/ROM
/// runs and a text service listens, it is greeted before it says
/// anything, as LinBPQ sends its connect text to any caller but a
/// node it knows.
#[test]
fn a_link_to_the_node_from_a_station_that_is_not_a_neighbor_is_greeted_before_it_speaks() {
    let nodes = nodes();
    let (dir, runtime) = (&nodes.dir, &nodes.runtime);

    let listener = runtime.block_on(listening(
        &nodes.a_sessions,
        packet_api::listen_request::Listen::Ax25(packet_api::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(say_and_hang_up(listener, "hello from N7LEM"));

    let (_, stdout, stderr) = bins().place_call(&[
        "N7LEM",
        "--from",
        "KZ2X",
        "--protocol",
        "ax25",
        "--port",
        "vhf",
        "--sessions",
        &nodes.b_sessions,
        "--seconds",
        "5",
    ]);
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

/// Three stations in a chain, the far one reachable only through the
/// middle: N7LEM on 2 m, VK3XX on 70 cm, VK2DOT on both.  N7LEM and
/// VK3XX share no channel, so neither hears the other's NODES; each
/// can learn the other only from what VK2DOT broadcasts of what it
/// learned.  A NET/ROM circuit must then cross both hops.
///
/// `tests/inp3.rs` covers two hops for INP3's RIFs and this file
/// covered one hop for NODES; nothing covered two hops for NODES
/// (ukza-w67).
#[test]
fn a_node_two_hops_away_is_learned_from_nodes_and_a_circuit_reaches_it() {
    let dir = log_dir();
    let bins = bins();
    let ether = Ether::start(&bins, &dir, &["2m", "70cm"]);
    let a = Packetd::start(&bins, &dir, "a", &vhf_node("N7LEM", &ether.at));
    let b = Packetd::start(
        &bins,
        &dir,
        "b",
        &vhf_node("VK2DOT", &ether.at).port("uhf", "70cm"),
    );
    let c = Packetd::start(
        &bins,
        &dir,
        "c",
        &node_station("VK3XX", &ether.at).port("uhf", "70cm"),
    );

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let a_sessions = a.sessions.url();
    let c_sessions = c.sessions.url();
    // The middle node and C's answer at their callsigns, as a session
    // daemon's node would, or they announce nothing (ukza-4y8).
    let _b_node = runtime.block_on(node_answering(&b.sessions.url(), "VK2DOT"));
    let _c_node = runtime.block_on(node_answering(&c_sessions, "VK3XX"));
    let logs = || {
        format!(
            "A:\n{}\nB:\n{}\nC:\n{}",
            tail(&dir.join("a.log")),
            tail(&dir.join("b.log")),
            tail(&dir.join("c.log"))
        )
    };

    // A serves N7LEM, which puts NODEA in its NODES for B to pass on.
    let listener = runtime.block_on(listening(&a_sessions, netrom_listen("N7LEM", "NODEA")));
    let server = runtime.spawn(serve_netrom(
        listener,
        "hello from NODEA",
        "hello from the caller",
        "vhf",
        "VK3XX-5",
    ));

    // C learns N7LEM, with its alias, through VK2DOT on C's only port.
    runtime.block_on(async {
        let mut on_c = client_at(&c_sessions).await;
        let to_a = until_async(
            Duration::from_secs(30),
            |routes| {
                format!(
                    "C never learned N7LEM two hops away: {routes:?}\n{}",
                    logs()
                )
            },
            async || {
                let routes = on_c
                    .routes(packet_api::RoutesRequest {})
                    .await
                    .unwrap()
                    .into_inner();
                let found = routes
                    .destinations
                    .iter()
                    .find(|d| d.station == Some(station("N7LEM")))
                    .cloned();
                found.ok_or(routes)
            },
        )
        .await;
        assert_eq!(to_a.neighbor, Some(station("VK2DOT")));
        assert_eq!(to_a.port, "uhf", "C reaches its neighbor on its own port");
        assert_eq!(
            to_a.hops, None,
            "NODES says how good a route is, not how long it is"
        );
        assert_eq!(to_a.alias.map(|a| a.alias), Some("NODEA".into()));
    });

    // The call from C, which only VK2DOT can forward.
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
        "10",
    ]);
    assert!(
        stderr.contains("connected to N7LEM"),
        "the two-hop call was not placed:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    assert!(
        stdout.contains("hello from NODEA"),
        "the listener's greeting did not come back two hops:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
}
