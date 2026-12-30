// SPDX-License-Identifier: ISC

//! ROSE between two packetd over the ether: each is the other's neighbor
//! and route, A serves its X.121 address, and `call --protocol rose`
//! from B, calling N7LEM-9 there, restarts the link, places the call,
//! and gets A's greeting.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md), rose.

use std::process::Command;
use std::time::Duration;

use urf::ax25;
use urf::packet::Closed;
use urf::packet::calls::{Bind, Cause, Rose};
use urf::packet::wire::{Bounded, Settings};
use urf::rose::wire::{Dial, Digipeaters, Name};

use interop::packetd as support;
use support::ax25_listen;
use support::rose_listen;
use support::{
    Address, Ether, Packetd, Station, Taken, bins, greet_and_wait, listening, log_dir, log_says,
    plain, serve_circuit, station, tail, until, until_async, x121,
};

async fn every_neighbor_restarted(client_socket: &str) {
    let client = support::client_at(client_socket).await;
    let waiting = |why: String| format!("{client_socket}: {why}");
    until_async(Duration::from_secs(20), waiting, async || {
        let neighbors = client.neighbors().await.map_err(|why| why.to_string())?;
        let restarted = neighbors
            .iter()
            .filter(|status| status.configured)
            .all(|status| status.rose.as_ref().is_some_and(|rose| rose.restarted));
        if restarted { Ok(()) } else { Err(format!("a neighbor not restarted: {neighbors:?}")) }
    })
    .await;
}

async fn every_link_restarted(stations: &[&Packetd]) {
    for station in stations {
        every_neighbor_restarted(&station.client.url()).await;
    }
}

/// A ROSE call placed at `client_socket` to `dst` for `user`, calling
/// `called`: the circuit once packetd has it up, which keeps the call
/// up while it is held.
async fn place_rose_call(client_socket: &str, dst: &str, user: &str, called: &str) -> Taken<Rose> {
    let dial = Dial {
        destination: x121(dst),
        called: Some(station(called)),
        via: Digipeaters::DIRECT,
        options: Settings::default(),
        user_data: Default::default(),
    };
    let client = support::client_at(client_socket).await;
    let from = client.rose_station(station(user)).await.unwrap();
    support::placed(client, (Name::new(from), dial)).await
}

fn every_call() -> Bind<Rose> {
    Bind { backlog: Bounded::new(64), ..rose_listen("VK3XX-9", "2080000003") }
}

/// One ether and three packetd on it, A, B and C, each with these route
/// lines.
struct Three {
    dir: support::LogDir,
    _ether: Ether,
    _a: Packetd,
    _b: Packetd,
    _c: Packetd,
    a_client_socket: String,
    b_client_socket: String,
    c_client_socket: String,
}

impl Three {
    fn start(a_routes: &str, b_routes: &str, c_routes: &str) -> Self {
        Self::start_with_b(a_routes, b_routes, c_routes, |b| b)
    }

    fn start_with_b(
        a_routes: &str,
        b_routes: &str,
        c_routes: &str,
        configured: impl FnOnce(Station) -> Station,
    ) -> Self {
        let dir = log_dir();
        let bins = bins();
        let ether = Ether::start(&bins, &dir, &["2m"]);
        let a = routed("N7LEM", &ether.at, "2080000001", a_routes);
        let b = configured(routed("VK2DOT", &ether.at, "2080000002", b_routes));
        let c = routed("VK3XX", &ether.at, "2080000003", c_routes);
        let a = Packetd::start(&bins, &dir, "a", &a);
        let b = Packetd::start(&bins, &dir, "b", &b);
        let c = Packetd::start(&bins, &dir, "c", &c);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(every_link_restarted(&[&a, &b, &c]));
        Self {
            a_client_socket: a.client.url(),
            b_client_socket: b.client.url(),
            c_client_socket: c.client.url(),
            dir,
            _ether: ether,
            _a: a,
            _b: b,
            _c: c,
        }
    }

    fn log(&self, name: &str) -> String {
        plain(&std::fs::read_to_string(self.dir.join(format!("{name}.log"))).unwrap_or_default())
    }

    /// Whether `name`'s log says `line`, waiting for the daemon to
    /// write it: a line that follows an event is not on disk the
    /// instant the event is.
    fn log_says(&self, name: &str, line: &str) -> bool {
        log_says(&self.dir.join(format!("{name}.log")), line, Duration::from_secs(5))
    }

    fn logs(&self) -> String {
        format!(
            "A:\n{}\nB:\n{}\nC:\n{}",
            tail(&self.dir.join("a.log")),
            tail(&self.dir.join("b.log")),
            tail(&self.dir.join("c.log"))
        )
    }

    /// Wait until `name`'s log says `text`.
    fn wait_for_log(&self, name: &str, text: &str, what: &str) {
        assert!(
            log_says(&self.dir.join(format!("{name}.log")), text, Duration::from_secs(20)),
            "{what}:\n{}",
            self.logs()
        );
    }

    /// `call` from A over ROSE to `dst`, calling VK3XX-9 there for
    /// N7LEM-5: its stdout and stderr once it is done.
    fn call_from_a(&self, dst: &str, seconds: &str) -> (String, String) {
        let (_, stdout, stderr) = bins().place_call(&[
            dst,
            "--from",
            "N7LEM-5",
            "--protocol",
            "rose",
            "--to-call",
            "VK3XX-9",
            "--client",
            &self.a_client_socket,
            "--send",
            "hello from the caller",
            "--seconds",
            seconds,
        ]);
        (stdout, stderr)
    }
}

/// A packetd station on the ether's 2m channel that does ROSE at
/// `address`, with these `route` lines.
fn routed(callsign: &str, modem: &Address, address: &str, routes: &str) -> Station {
    Station::new(callsign, modem)
        .port_with("vhf", "2m", "t1 \"2s\"\nt2 \"500ms\"\nt3 \"2s\"\nn2 3")
        .block("rose {\n}\n")
        .rose(address, routes)
}

/// A packetd station on the ether's 2m channel that does ROSE at
/// `address`, reaching `other_address` through `other`.
fn paired(
    callsign: &str,
    modem: &Address,
    address: &str,
    other: &str,
    other_address: &str,
) -> Station {
    routed(
        callsign,
        modem,
        address,
        &format!("    route \"{other_address}\" via=\"{other}\" port=\"vhf\""),
    )
}

#[test]
fn a_rose_call_between_two_packetd_reaches_the_listener_and_answers() {
    let dir = log_dir();
    let bins = bins();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let a = Packetd::start(
        &bins,
        &dir,
        "a",
        &paired("N7LEM", &ether.at, "2080000001", "VK2DOT", "2080000002"),
    );
    let b = Packetd::start(
        &bins,
        &dir,
        "b",
        &paired("VK2DOT", &ether.at, "2080000002", "N7LEM", "2080000001"),
    );
    let a_client_socket = a.client.url();
    let b_client_socket = b.client.url();

    let runtime = tokio::runtime::Runtime::new().unwrap();

    // A serves whatever is dialled over ROSE, before B calls.
    let listener =
        runtime.block_on(listening(&a_client_socket, rose_listen("N7LEM-9", "2080000001")));
    let server = runtime.spawn(serve_circuit(
        listener,
        "hello from NODEA",
        "hello from the caller",
        Some("vhf"),
        Some(station("VK2DOT-5")),
    ));

    // The call from B, over ROSE.
    let (_, stdout, stderr) = bins.place_call(&[
        "2080000001",
        "--from",
        "VK2DOT-5",
        "--protocol",
        "rose",
        "--to-call",
        "N7LEM-9",
        "--client",
        &b_client_socket,
        "--send",
        "hello from the caller",
        "--seconds",
        "10",
    ]);
    assert!(
        stderr.contains("connected to 2080000001") && stderr.contains("over rose"),
        "the call was not placed over ROSE:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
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
    let a_log = plain(&std::fs::read_to_string(dir.join("a.log")).unwrap());
    assert!(
        a_log.contains("ROSE: call held") && a_log.contains("called_call=N7LEM-9"),
        "A did not take a call for N7LEM-9:\n{}",
        tail(&dir.join("a.log"))
    );
}

/// A calls C through B: B has no listener for C's address, only a
/// route to it, so it switches the call, a channel on each side,
/// and every packet either way is rewritten to the other channel.
#[test]
fn a_rose_call_through_a_transit_node_reaches_the_far_end() {
    let dir = log_dir();
    let bins = bins();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let a = Packetd::start(
        &bins,
        &dir,
        "a",
        &routed(
            "N7LEM",
            &ether.at,
            "2080000001",
            "    route \"2080000003\" via=\"VK2DOT\" port=\"vhf\"",
        ),
    );
    let b = Packetd::start(
        &bins,
        &dir,
        "b",
        &routed(
            "VK2DOT",
            &ether.at,
            "2080000002",
            "    route \"2080000001\" via=\"N7LEM\" port=\"vhf\"\n    route \"2080000003\" via=\"VK3XX\" port=\"vhf\"",
        ),
    );
    let c = Packetd::start(
        &bins,
        &dir,
        "c",
        &routed(
            "VK3XX",
            &ether.at,
            "2080000003",
            "    route \"2080000001\" via=\"VK2DOT\" port=\"vhf\"",
        ),
    );
    let a_client_socket = a.client.url();
    let c_client_socket = c.client.url();
    let logs = || {
        format!(
            "A:\n{}\nB:\n{}\nC:\n{}",
            tail(&dir.join("a.log")),
            tail(&dir.join("b.log")),
            tail(&dir.join("c.log"))
        )
    };

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(every_link_restarted(&[&a, &b, &c]));

    // C serves whatever is dialled over ROSE, before A calls.
    let listener =
        runtime.block_on(listening(&c_client_socket, rose_listen("VK3XX-9", "2080000003")));
    let server = runtime.spawn(serve_circuit(
        listener,
        "hello from NODEC",
        "hello from the caller",
        Some("vhf"),
        Some(station("N7LEM-5")),
    ));

    // The call from A, through B, over ROSE.
    let (_, stdout, stderr) = bins.place_call(&[
        "2080000003",
        "--from",
        "N7LEM-5",
        "--protocol",
        "rose",
        "--to-call",
        "VK3XX-9",
        "--client",
        &a_client_socket,
        "--send",
        "hello from the caller",
        "--seconds",
        "10",
    ]);
    assert!(
        stderr.contains("connected to 2080000003") && stderr.contains("over rose"),
        "the call was not placed over ROSE:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    assert!(
        stdout.contains("hello from NODEC"),
        "the listener's greeting did not reach the caller:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
    let b_log = || plain(&std::fs::read_to_string(dir.join("b.log")).unwrap());
    assert!(
        b_log().contains("ROSE: call switched") && b_log().contains("called=2080-000003"),
        "B did not switch the call:\n{}",
        logs()
    );
    assert!(
        log_says(&dir.join("b.log"), "ROSE: switched call over", Duration::from_secs(10)),
        "B did not end the switched call when the call cleared:\n{}",
        logs()
    );
    let c_log = plain(&std::fs::read_to_string(dir.join("c.log")).unwrap());
    assert!(
        c_log.contains("ROSE: call held") && c_log.contains("called_call=VK3XX-9"),
        "C did not take a call for VK3XX-9:\n{}",
        logs()
    );
}

/// A calls C through B, and C dies: B's link to C fails, B clears
/// A's side of the switched call as out of order, saying the call
/// failed at B, and A's caller is told.
#[test]
fn a_switched_call_is_cleared_when_the_far_link_is_lost() {
    let dir = log_dir();
    let bins = bins();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let a = Packetd::start(
        &bins,
        &dir,
        "a",
        &routed(
            "N7LEM",
            &ether.at,
            "2080000001",
            "    route \"2080000003\" via=\"VK2DOT\" port=\"vhf\"",
        ),
    );
    let b = Packetd::start(
        &bins,
        &dir,
        "b",
        &routed(
            "VK2DOT",
            &ether.at,
            "2080000002",
            "    route \"2080000001\" via=\"N7LEM\" port=\"vhf\"\n    route \"2080000003\" via=\"VK3XX\" port=\"vhf\"",
        ),
    );
    let c = Packetd::start(
        &bins,
        &dir,
        "c",
        &routed(
            "VK3XX",
            &ether.at,
            "2080000003",
            "    route \"2080000001\" via=\"VK2DOT\" port=\"vhf\"",
        ),
    );
    let a_client_socket = a.client.url();
    let c_client_socket = c.client.url();
    let log_of = |name: &str| plain(&std::fs::read_to_string(dir.join(name)).unwrap_or_default());
    let logs = || {
        format!(
            "A:\n{}\nB:\n{}\nC:\n{}",
            tail(&dir.join("a.log")),
            tail(&dir.join("b.log")),
            tail(&dir.join("c.log"))
        )
    };
    let wait_for_log = |name: &str, text: &str, what: &str| {
        assert!(log_says(&dir.join(name), text, Duration::from_secs(20)), "{what}:\n{}", logs());
    };

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(every_link_restarted(&[&a, &b, &c]));

    // C greets and stays; it will not live to see the end.
    let listener =
        runtime.block_on(listening(&c_client_socket, rose_listen("VK3XX-9", "2080000003")));
    let _server = runtime.spawn(greet_and_wait(listener, "hello from NODEC"));

    // The call from A, through B, kept up for as long as it lasts.
    let mut caller = Command::new(bins.call())
        .args([
            "2080000003",
            "--from",
            "N7LEM-5",
            "--protocol",
            "rose",
            "--to-call",
            "VK3XX-9",
            "--client",
            &a_client_socket,
            "--send",
            "hello from the caller",
            "--seconds",
            "60",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("run call");
    wait_for_log("a.log", "ROSE: call up", "A's call never came up");
    wait_for_log("b.log", "ROSE: call switched", "B did not switch the call");

    // C dies.  B's link to it fails, and B clears A's side.
    drop(c);
    wait_for_log(
        "b.log",
        "ROSE: switched call cleared; its other leg is gone",
        "B did not clear the switched call when its link to C went",
    );
    wait_for_log("a.log", "ROSE: the call failed there", "A was not told the call failed at B");
    assert!(
        log_of("a.log").contains("at=VK2DOT address=2080-000002"),
        "A was told the call failed somewhere other than B:\n{}",
        logs()
    );
    let status = until(
        Duration::from_secs(20),
        |()| format!("the caller was not told the call ended:\n{}", logs()),
        || caller.try_wait().expect("wait for call").ok_or(()),
    );
    let output = caller.wait_with_output().expect("the caller's output");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("the call ended: cleared, cause 9 diagnostic 0"),
        "the caller did not report the call ending ({status}):\nstderr: {stderr}\n{}",
        logs()
    );
    assert!(
        !log_of("b.log").contains("ROSE: switched call over"),
        "B ended the switched call as a clear crossing, not as a lost link:\n{}",
        logs()
    );
}

/// A calls an address every node routes onward and none serves: A
/// sends it to B, B to C, C back to A, and A, a transit node for it
/// now, to B again.  B sees its own switched call come back, the
/// same caller calling the same callsign, and clears it as not
/// obtainable, so the caller hears out of order rather than the call
/// circling until the channels run out.
#[test]
fn a_call_that_loops_back_to_a_transit_node_is_refused() {
    let three = Three::start(
        "    route \"2080000009\" via=\"VK2DOT\" port=\"vhf\"\n    route \"2080000003\" via=\"VK3XX\" port=\"vhf\"",
        "    route \"2080000009\" via=\"VK3XX\" port=\"vhf\"\n    route \"2080000001\" via=\"N7LEM\" port=\"vhf\"",
        "    route \"2080000009\" via=\"N7LEM\" port=\"vhf\"\n    route \"2080000002\" via=\"VK2DOT\" port=\"vhf\"",
    );
    let (stdout, stderr) = three.call_from_a("2080000009", "10");
    assert!(
        stderr.contains("call failed: cleared, cause 9 diagnostic 120"),
        "the caller was not refused as out of order:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        three.logs()
    );
    assert!(
        three.log_says("b", "ROSE: a call looping back; not obtainable"),
        "B did not see its call come back:\n{}",
        three.logs()
    );
    assert!(
        three.log_says("a", "ROSE: the call failed there")
            && three.log_says("a", "at=VK2DOT address=2080-000002"),
        "A was not told the call failed at B:\n{}",
        three.logs()
    );
    // The clear crosses every switched call on its way back, and each ends.
    for name in ["a", "b", "c"] {
        three.wait_for_log(
            name,
            "ROSE: switched call over",
            &format!("{name} did not end its switched call when the clear crossed"),
        );
    }
}

/// B has every channel to C in use with calls of its own when A's
/// call for C arrives: B has no channel to switch it onto and clears
/// it as network congestion, so the caller hears busy.
#[test]
fn a_transit_node_with_no_free_channel_refuses_the_call_as_busy() {
    let three = Three::start_with_b(
        "    route \"2080000003\" via=\"VK2DOT\" port=\"vhf\"",
        "    route \"2080000001\" via=\"N7LEM\" port=\"vhf\"\n    route \"2080000003\" via=\"VK3XX\" port=\"vhf\"",
        "    route \"2080000001\" via=\"VK2DOT\" port=\"vhf\"",
        |b| b.neighbor("vhf", "VK3XX", 50, &[]),
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();

    // C takes every call, and holds them.
    let listener = runtime.block_on(listening(&three.c_client_socket, every_call()));
    let _answering = runtime.spawn(listener.answer_all());

    // B fills its channels to C: B's limit for C is 50 calls, and B
    // takes them from the top as the DTE.
    let held: Vec<_> = runtime.block_on(async {
        let mut held = Vec::new();
        for n in 0..50 {
            held.push(
                place_rose_call(
                    &three.b_client_socket,
                    "2080000003",
                    &format!("VK2DOT-{}", n % 15 + 1),
                    "VK3XX-9",
                )
                .await,
            );
        }
        held
    });
    assert_eq!(held.len(), 50);

    let (stdout, stderr) = three.call_from_a("2080000003", "10");
    assert!(
        stderr.contains("call failed: cleared, cause 5 diagnostic 71"),
        "the caller was not refused as busy:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        three.logs()
    );
    assert!(
        three.log_says("b", "ROSE: no free channel for a call"),
        "B did not run out of channels:\n{}",
        three.logs()
    );
    assert!(
        three.log_says("a", "ROSE: the call failed there")
            && three.log_says("a", "at=VK2DOT address=2080-000002"),
        "A was not told the call failed at B:\n{}",
        three.logs()
    );
    drop(held);
}

/// B holds fifty calls to C and lets every one go at once: fifty
/// CLEAR REQUESTs for one link, more than the link takes at a time.
/// None may be dropped, or C keeps a call up until its idle timer;
/// what waits for the link waits, and C sees every call end.
#[test]
fn every_clear_reaches_the_neighbor_when_many_calls_let_go_at_once() {
    let three = Three::start(
        "    route \"2080000003\" via=\"VK2DOT\" port=\"vhf\"",
        "    route \"2080000001\" via=\"N7LEM\" port=\"vhf\"\n    route \"2080000003\" via=\"VK3XX\" port=\"vhf\"",
        "    route \"2080000001\" via=\"VK2DOT\" port=\"vhf\"",
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&three.c_client_socket, every_call()));
    let _answering = runtime.spawn(listener.answer_all());
    let held: Vec<_> = runtime.block_on(async {
        let mut held = Vec::new();
        for n in 0..50 {
            held.push(
                place_rose_call(
                    &three.b_client_socket,
                    "2080000003",
                    &format!("VK2DOT-{}", n % 15 + 1),
                    "VK3XX-9",
                )
                .await,
            );
        }
        held
    });
    let letting_go: Vec<_> = held.into_iter().map(|call| runtime.spawn(call.hang_up())).collect();
    runtime.block_on(async {
        for call in letting_go {
            call.await.unwrap();
        }
    });

    until(
        Duration::from_secs(30),
        |closed| format!("C saw only {closed} of 50 calls end:\n{}", three.logs()),
        || {
            let closed = three.log("c").matches("ROSE: call closed").count();
            (closed == 50).then_some(()).ok_or(closed)
        },
    );
    assert!(
        !three.log("b").contains("link queue full"),
        "B dropped what waited for its link to C:\n{}",
        three.logs()
    );
}

/// A user with a plain TNC, W1AW, calls N7LEM-9 at A's address through
/// B, a ROSE switch, as W2VY's switches are called: `C N7LEM-9 V
/// VK2DOT,<address>` (W2VY, "The ROSE X.25 Packet Switch", 1989,
/// Addressing).  B answers the link as N7LEM-9, places the call to the
/// address, and splices the two; the user hears A's listener, and A's
/// listener the user.
fn a_user_calls_through_a_switch(fields: &[&str]) {
    let dir = log_dir();
    let bins = bins();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let a = Packetd::start(
        &bins,
        &dir,
        "a",
        &paired("N7LEM", &ether.at, "2080000001", "VK2DOT", "2080000002"),
    );
    let _b = Packetd::start(
        &bins,
        &dir,
        "b",
        &paired("VK2DOT", &ether.at, "2080000002", "N7LEM", "2080000001"),
    );
    let user = Packetd::start(
        &bins,
        &dir,
        "user",
        &Station::new("W1AW", &ether.at).port_with(
            "vhf",
            "2m",
            "t1 \"2s\"\nt2 \"500ms\"\nt3 \"2s\"\nn2 3",
        ),
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener =
        runtime.block_on(listening(&a.client.url(), rose_listen("N7LEM-9", "2080000001")));
    let server = runtime.spawn(serve_circuit(
        listener,
        "hello from NODEA",
        "hello from the user",
        Some("vhf"),
        Some(station("W1AW")),
    ));

    let mut args = vec!["N7LEM-9", "--from", "W1AW", "--protocol", "ax25", "--port", "vhf"];
    for field in std::iter::once("VK2DOT").chain(fields.iter().copied()) {
        args.extend(["--via", field]);
    }
    let client_socket = user.client.url();
    args.extend(["--client", &client_socket, "--send", "hello from the user", "--seconds", "15"]);
    let (_, stdout, stderr) = bins.place_call(&args);
    let logs = || {
        format!(
            "A:\n{}\nB:\n{}\nuser:\n{}",
            tail(&dir.join("a.log")),
            tail(&dir.join("b.log")),
            tail(&dir.join("user.log"))
        )
    };
    assert!(
        stderr.contains("connected to N7LEM-9"),
        "the switch did not answer the user's link:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    assert!(
        stdout.contains("hello from NODEA"),
        "the listener's greeting did not reach the user:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(20), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });
    let a_log = plain(&std::fs::read_to_string(dir.join("a.log")).unwrap());
    assert!(
        a_log.contains("ROSE: call held") && a_log.contains("called_call=N7LEM-9"),
        "A did not take a call for N7LEM-9:\n{}",
        logs()
    );
}

#[test]
fn a_user_calling_a_national_address_through_a_switch_reaches_the_listener_there() {
    a_user_calls_through_a_switch(&["000001"]);
}

#[test]
fn a_user_calling_an_address_with_its_dnic_through_a_switch_reaches_the_listener_there() {
    a_user_calls_through_a_switch(&["2080", "000001"]);
}

/// A calls W1AW at B's address.  No listener at B takes the call, so B,
/// a ROSE switch with a user port, holds it and places a link to W1AW
/// there, from the calling station as though through A's address and
/// B, and puts the call through once W1AW answers (W2VY, "The ROSE
/// X.25 Packet Switch", 1989, USERPORT): the caller hears W1AW.
#[test]
fn a_call_for_a_user_at_a_switch_is_put_through_on_its_user_port() {
    let dir = log_dir();
    let bins = bins();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let a = Packetd::start(
        &bins,
        &dir,
        "a",
        &paired("N7LEM", &ether.at, "2080000001", "VK2DOT", "2080000002"),
    );
    let _b = Packetd::start(
        &bins,
        &dir,
        "b",
        &Station::new("VK2DOT", &ether.at)
            .port_with("vhf", "2m", "t1 \"2s\"\nt2 \"500ms\"\nt3 \"2s\"\nn2 3")
            .block("rose {\n    user-port \"vhf\"\n}\n")
            .rose("2080000002", r#"route "2080000001" via="N7LEM" port="vhf""#),
    );
    let user = Packetd::start(
        &bins,
        &dir,
        "user",
        &Station::new("W1AW", &ether.at).port_with(
            "vhf",
            "2m",
            "t1 \"2s\"\nt2 \"500ms\"\nt3 \"2s\"\nn2 3",
        ),
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&user.client.url(), ax25_listen("W1AW")));
    let server = runtime.spawn(greet_and_wait(listener, "hello from W1AW"));

    let (_, stdout, stderr) = bins.place_call(&[
        "2080000002",
        "--from",
        "N7LEM-5",
        "--protocol",
        "rose",
        "--to-call",
        "W1AW",
        "--client",
        &a.client.url(),
        "--seconds",
        "10",
    ]);
    let logs = || {
        format!(
            "A:\n{}\nB:\n{}\nuser:\n{}",
            tail(&dir.join("a.log")),
            tail(&dir.join("b.log")),
            tail(&dir.join("user.log"))
        )
    };
    assert!(
        stdout.contains("hello from W1AW"),
        "the user's greeting did not reach the caller:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    let hung_up = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(20), server)
            .await
            .expect("the user's listener should finish")
            .unwrap()
    });
    assert!(
        matches!(hung_up, Closed::Ended(Cause::Protocol(ax25::wire::Ended::Disconnected))),
        "the caller's hang-up reached the user, not {hung_up}:\n{}",
        logs()
    );
}

#[test]
fn a_switch_with_user_access_false_answers_no_user_and_puts_no_call_through_to_one() {
    let dir = log_dir();
    let bins = bins();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let port = "t1 \"2s\"\nt2 \"500ms\"\nt3 \"2s\"\nn2 3";
    let a = Packetd::start(
        &bins,
        &dir,
        "a",
        &paired("N7LEM", &ether.at, "2080000001", "VK2DOT", "2080000002"),
    );
    let b = Packetd::start(
        &bins,
        &dir,
        "b",
        &Station::new("VK2DOT", &ether.at)
            .port_with("vhf", "2m", port)
            .block("rose {\n    user-access #false\n}\n")
            .rose("2080000002", r#"route "2080000001" via="N7LEM" port="vhf""#),
    );
    let user = Packetd::start(
        &bins,
        &dir,
        "user",
        &Station::new("W1AW", &ether.at).port_with("vhf", "2m", port),
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(every_link_restarted(&[&a, &b]));
    let _listener = runtime.block_on(listening(&user.client.url(), ax25_listen("W1AW")));
    let logs = || {
        format!(
            "A:\n{}\nB:\n{}\nuser:\n{}",
            tail(&dir.join("a.log")),
            tail(&dir.join("b.log")),
            tail(&dir.join("user.log"))
        )
    };

    let user_client_socket = user.client.url();
    let through_b = ["--via", "VK2DOT", "--via", "2080", "--via", "000001"];
    let mut args = vec!["N7LEM-9", "--from", "W1AW-1", "--protocol", "ax25", "--port", "vhf"];
    args.extend(through_b);
    args.extend(["--client", &user_client_socket, "--seconds", "5"]);
    let (connected, stdout, stderr) = bins.place_call(&args);
    assert_eq!(
        (connected, stdout.as_str(), stderr.as_str()),
        (false, "", "call failed: timed out\n"),
        "{}",
        logs()
    );

    let a_client_socket = a.client.url();
    let args = ["2080000002", "--from", "N7LEM-5", "--protocol", "rose", "--to-call", "W1AW"];
    let (connected, stdout, stderr) =
        bins.place_call(&[&args[..], &["--client", &a_client_socket, "--seconds", "5"]].concat());
    assert!(!connected && stdout.is_empty(), "stdout: {stdout}\nstderr: {stderr}\n{}", logs());
    assert!(
        stderr.contains("call failed: cleared, cause 5 diagnostic 120"),
        "stderr: {stderr}\n{}",
        logs()
    );
}
