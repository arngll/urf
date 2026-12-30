// SPDX-License-Identifier: ISC

//! The daemon's health follows its modem, and a modem that comes
//! back takes its links down with it.
//!
//! A modem is the daemon's only way onto the air, so `grpc.health.v1`
//! on the session interface says SERVING only while every modem's
//! receive stream is up; a probe sees NOT_SERVING while the modem is
//! gone and SERVING again once the adapter has reconnected.  A link
//! that was up across a modem restart has state the modem no longer
//! shares (a DCD it never saw, frames it never passed), so the switch
//! disconnects every link on that modem's ports when the stream comes
//! back, and the peers establish afresh.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md),
//! "Modem state".

use std::path::Path;
use std::time::{Duration, Instant};

use tonic_health::pb::HealthCheckRequest;
use tonic_health::pb::health_check_response::ServingStatus;
use tonic_health::pb::health_client::HealthClient;

use urf::packet::Closed;

use interop::packetd as support;
use support::ax25_listen;
use support::{
    Address, Ether, Packetd, Station, bins, dial, listening, log_dir, socket_at, tail, tried_async,
};
use testkit::packetd::Bins;

/// A packetd station on the ether's 2m channel with short link timers.
fn station_on(callsign: &str, modem: &Address) -> Station {
    Station::new(callsign, modem).port_with("vhf", "2m", "t1 \"1s\"\nt2 \"300ms\"")
}

/// The ether again, where the first one was: the stations were
/// configured for that address.
fn ether_again(bins: &Bins, dir: &Path, at: &Address) -> Ether {
    Ether::start_at(bins, dir, "ether-2.log", &at.listen(), &["2m"], &[])
}

async fn health(client_socket: &str) -> ServingStatus {
    let channel = dial::dial(&client_socket.parse().unwrap()).await.unwrap();
    let mut client = HealthClient::new(channel);
    let response =
        client.check(HealthCheckRequest { service: String::new() }).await.unwrap().into_inner();
    ServingStatus::try_from(response.status).unwrap()
}

/// The health of `client_socket` once it is `wanted`, or what it still
/// is after `within`.
async fn health_becomes(
    client_socket: &str,
    wanted: ServingStatus,
    within: Duration,
) -> ServingStatus {
    tried_async(within, async || {
        let status = health(client_socket).await;
        if status == wanted { Ok(status) } else { Err(status) }
    })
    .await
    .unwrap_or_else(|status| status)
}

#[test]
fn health_says_serving_only_while_the_modem_is_there() {
    let dir = log_dir();
    let bins = bins();
    let first = Ether::start_with(&bins, &dir, "ether-1.log", &["2m"], &[]);
    let modem = first.at.clone();
    let a = Packetd::start(&bins, &dir, "a", &station_on("N7LEM", &modem));
    let a_client_socket = a.client.url();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        assert_eq!(
            health(&a_client_socket).await,
            ServingStatus::Serving,
            "A:\n{}",
            tail(&dir.join("a.log"))
        );
        drop(first);
        assert_eq!(
            health_becomes(&a_client_socket, ServingStatus::NotServing, Duration::from_secs(10))
                .await,
            ServingStatus::NotServing,
            "the modem is gone but A still says it serves:\n{}",
            tail(&dir.join("a.log"))
        );
        let _second = ether_again(&bins, &dir, &modem);
        assert_eq!(
            health_becomes(&a_client_socket, ServingStatus::Serving, Duration::from_secs(40)).await,
            ServingStatus::Serving,
            "the modem is back but A still says it does not serve:\n{}",
            tail(&dir.join("a.log"))
        );
    });
}

#[test]
fn a_modem_not_there_yet_is_waited_for() {
    let dir = log_dir();
    let bins = bins();
    let modem = Address::Unix(socket_at(&dir, "ether.sock"));
    let a = Packetd::serving(&bins, &dir, "a", &station_on("N7LEM", &modem));
    a.start_ports();
    let a_client_socket = a.client.url();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        assert_eq!(
            health(&a_client_socket).await,
            ServingStatus::NotServing,
            "A:\n{}",
            tail(&dir.join("a.log"))
        );
        let _ether = ether_again(&bins, &dir, &modem);
        assert_eq!(
            health_becomes(&a_client_socket, ServingStatus::Serving, Duration::from_secs(40)).await,
            ServingStatus::Serving,
            "the modem is there but A still says it does not serve:\n{}",
            tail(&dir.join("a.log"))
        );
    });
}

#[test]
fn a_link_comes_down_when_its_modem_comes_back() {
    let dir = log_dir();
    let bins = bins();
    let first = Ether::start_with(&bins, &dir, "ether-1.log", &["2m"], &[]);
    let modem = first.at.clone();
    let a = Packetd::start(&bins, &dir, "a", &station_on("N7LEM", &modem));
    let b = Packetd::start(&bins, &dir, "b", &station_on("VK2DOT", &modem));
    let a_client_socket = a.client.url();
    let b_client_socket = b.client.url();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&a_client_socket, ax25_listen("N7LEM")));
    let caller = std::thread::spawn(move || {
        support::bins().place_call(&[
            "N7LEM",
            "--from",
            "VK2DOT",
            "--protocol",
            "ax25",
            "--port",
            "vhf",
            "--client",
            &b_client_socket,
            "--send",
            "hello from the caller",
            "--seconds",
            "90",
        ])
    });

    let closed_by = runtime.block_on(async {
        let mut taken = listener.accept().await;
        taken.hear().await;
        drop(first);
        tokio::time::sleep(Duration::from_secs(1)).await;
        let _second = ether_again(&bins, &dir, &modem);
        let restarted = Instant::now();
        let closed =
            tokio::time::timeout(Duration::from_secs(60), support::closed(&mut taken)).await;
        (closed, restarted.elapsed())
    });
    let (closed, after) = closed_by;
    let closed = closed.unwrap_or_else(|_| {
        panic!(
            "the modem came back but A's link stayed up:\nA:\n{}\nB:\n{}",
            tail(&dir.join("a.log")),
            tail(&dir.join("b.log"))
        )
    });
    assert!(
        matches!(closed, Closed::Ended(_)),
        "the circuit ended without a Close: {closed}\nA:\n{}",
        tail(&dir.join("a.log"))
    );
    assert!(after < Duration::from_secs(45), "the link came down only after {after:?}");
    let (_, _, stderr) = caller.join().unwrap();
    assert!(stderr.contains("connected to N7LEM"), "the call was not placed: {stderr}");
    assert!(
        std::fs::read_to_string(dir.join("a.log"))
            .unwrap_or_default()
            .contains("modem came back; disconnecting its links"),
        "A did not say why it disconnected:\n{}",
        tail(&dir.join("a.log"))
    );
}
