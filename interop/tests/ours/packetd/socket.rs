// SPDX-License-Identifier: ISC

//! A modem on the same host is reached over a Unix domain socket:
//! the ether listens on a path, and two packetd name it in their modem
//! tables, and a call goes between them as it does over TCP.

use std::time::Duration;

use interop::packetd as support;
use support::ax25_listen;
use support::{
    Address, Ether, Packetd, Station, bins, client_at, listening, log_dir, serve_circuit,
    socket_at, tail,
};

#[test]
fn a_call_goes_between_two_packetd_on_a_modem_at_a_socket_path() {
    let dir = log_dir();
    let bins = bins();
    let socket = socket_at(&dir, "ether.sock");
    let ether = Ether::start_at(&bins, &dir, "ether.log", socket.to_str().unwrap(), &["2m"], &[]);
    let on_ether = |callsign: &str| Station::new(callsign, &ether.at).port("vhf", "2m");
    let a = Packetd::start(&bins, &dir, "a", &on_ether("N7LEM"));
    let b = Packetd::start(&bins, &dir, "b", &on_ether("VK2DOT"));
    let a_client_socket = a.client.url();
    let b_client_socket = b.client.url();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&a_client_socket, ax25_listen("N7LEM")));
    let server = runtime.spawn(serve_circuit(
        listener,
        "hello over the socket",
        "hello from the caller",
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
        "--client",
        &b_client_socket,
        "--send",
        "hello from the caller",
        "--seconds",
        "10",
    ]);
    assert!(
        stdout.contains("hello over the socket"),
        "the greeting did not reach the caller:\nstdout: {stdout}\nstderr: {stderr}\nether:\n{}\nA:\n{}\nB:\n{}",
        tail(&dir.join("ether.log")),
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

/// The session interface is reached over a socket too: a packetd told
/// to serve clients at a path answers a client that dials it.
#[test]
fn the_session_interface_is_served_on_a_socket_path() {
    let dir = log_dir();
    let bins = bins();
    let client_socket = socket_at(&dir, "a.sessions.sock");
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let a = Packetd::start(
        &bins,
        &dir,
        "a",
        &Station::new("N7LEM", &ether.at).client_at(&client_socket).port("vhf", "2m"),
    );
    assert_eq!(a.client, Address::Unix(client_socket.clone()));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let ports = runtime.block_on(async {
        let client = client_at(&a.client.url()).await;
        client.ports().await.unwrap()
    });
    // The loopback is where a call to an address this station
    // answers at is served.
    let names: Vec<String> = ports.iter().map(|port| port.name.to_string()).collect();
    assert_eq!(names, ["vhf", "LOCAL"]);
}
