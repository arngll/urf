// SPDX-License-Identifier: ISC

//! AX.25 between two packetd over the ether, with no radio and no
//! environment variable: A listens, and `call` from B connects, sends
//! a line, and gets A's greeting.  A listens on its own callsign in
//! one test and on a service SSID of it in the other, which is how a
//! BBS or a chat is addressed.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md).

use std::time::Duration;

use interop::packetd as support;
use support::ax25_listen;
use support::{LogDir, Packetd, Station, bins, listening, log_dir, serve_circuit, station, tail};

/// The ether and the two stations on it, N7LEM and VK2DOT, each with
/// a session service to listen and call on.  The guards stay until
/// the test ends, which is what stops the processes.
struct Ether {
    dir: LogDir,
    _ether: support::Ether,
    _a: Packetd,
    _b: Packetd,
    a_client_socket: String,
    b_client_socket: String,
}

/// Start the ether's 2m channel and both stations on it, each doing
/// AX.25 alone.
fn ether() -> Ether {
    let dir = log_dir();
    let bins = bins();
    let ether = support::Ether::start(&bins, &dir, &["2m"]);
    let on_ether = |callsign: &str| {
        Station::new(callsign, &ether.at).port("vhf", "2m").counting_retries_as_the_sdl_does()
    };
    let a = Packetd::start(&bins, &dir, "a", &on_ether("N7LEM"));
    let b = Packetd::start(&bins, &dir, "b", &on_ether("VK2DOT"));
    Ether {
        a_client_socket: a.client.url(),
        b_client_socket: b.client.url(),
        dir,
        _ether: ether,
        _a: a,
        _b: b,
    }
}

#[test]
fn an_ax25_call_between_two_packetd_reaches_the_listener_and_answers() {
    let ether = ether();
    let (dir, a_client_socket, b_client_socket) =
        (&ether.dir, &ether.a_client_socket, &ether.b_client_socket);

    let runtime = tokio::runtime::Runtime::new().unwrap();

    // A listens on its callsign, on every port, before B calls.
    let listener = runtime.block_on(listening(a_client_socket, ax25_listen("N7LEM")));
    let server = runtime.spawn(serve_circuit(
        listener,
        "hello from N7LEM",
        "hello from the caller",
        Some("vhf"),
        None,
    ));

    // The call from B, over AX.25 on port 1.
    let (_, stdout, stderr) = bins().place_call(&[
        "N7LEM",
        "--from",
        "VK2DOT",
        "--protocol",
        "ax25",
        "--port",
        "vhf",
        "--client",
        b_client_socket,
        "--send",
        "hello from the caller",
        "--seconds",
        "10",
    ]);
    assert!(
        stderr.contains("connected to N7LEM") && stderr.contains("over ax25"),
        "the call was not placed over AX.25:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );
    assert!(
        stdout.contains("hello from N7LEM"),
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
}

/// A service has a callsign of its own -- a BBS on an SSID, a chat --
/// which no port is named for.  The station answers there because a
/// listener says it does, on the port the call was heard on.
#[test]
fn an_ax25_call_to_a_service_callsign_reaches_its_listener() {
    let ether = ether();
    let (dir, a_client_socket, b_client_socket) =
        (&ether.dir, &ether.a_client_socket, &ether.b_client_socket);

    let runtime = tokio::runtime::Runtime::new().unwrap();

    // The BBS on N7LEM-4, where the port is N7LEM and nothing else
    // on the station answers to the SSID.
    let listener = runtime.block_on(listening(a_client_socket, ax25_listen("N7LEM-4")));
    let server = runtime.spawn(serve_circuit(
        listener,
        "hello from the BBS",
        "hello from the caller",
        Some("vhf"),
        None,
    ));

    let (_, stdout, stderr) = bins().place_call(&[
        "N7LEM-4",
        "--from",
        "VK2DOT",
        "--protocol",
        "ax25",
        "--port",
        "vhf",
        "--client",
        b_client_socket,
        "--send",
        "hello from the caller",
        "--seconds",
        "10",
    ]);
    assert!(
        stderr.contains("connected to N7LEM-4") && stderr.contains("over ax25"),
        "the call to the service callsign was not answered:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );
    assert!(
        stdout.contains("hello from the BBS"),
        "the service's greeting did not reach the caller:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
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

/// An operator at B's node calls N7LEM from the operator's own
/// callsign, which no port of B answers to, as LinBPQ places a node
/// user's call.  A hears the operator, and A's answers, addressed to
/// the operator, reach the link B placed.
#[test]
fn an_ax25_call_from_an_operators_callsign_is_heard_as_the_operator_and_answered() {
    let ether = ether();
    let (dir, a_client_socket, b_client_socket) =
        (&ether.dir, &ether.a_client_socket, &ether.b_client_socket);

    let runtime = tokio::runtime::Runtime::new().unwrap();

    let listener = runtime.block_on(listening(a_client_socket, ax25_listen("N7LEM")));
    let server = runtime.spawn(async move {
        let mut taken = listener.accept().await;
        let heard = taken.remote();
        taken.say("hello from N7LEM").await;
        let said = taken.read_to_end().await;
        (heard, String::from_utf8_lossy(&said).into_owned())
    });

    let (_, stdout, stderr) = bins().place_call(&[
        "N7LEM",
        "--from",
        "KZ2X",
        "--protocol",
        "ax25",
        "--port",
        "vhf",
        "--client",
        b_client_socket,
        "--send",
        "hello from the caller",
        "--seconds",
        "10",
    ]);
    assert!(
        stdout.contains("hello from N7LEM"),
        "the answer to the operator did not reach the caller:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );
    let (heard, said) = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the listener should finish")
            .unwrap()
    });
    assert_eq!(heard, station("KZ2X"));
    assert_eq!(said, "hello from the caller\r");
}
