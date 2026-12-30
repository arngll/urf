// SPDX-License-Identifier: ISC

//! ARNGLL between packetd over the ether: a datagram sent by `call
//! --msg` from B reaches `call --recv` on A with the exact text, and
//! B's node is acknowledged by A's at the MAC on the first try;
//! sent through C as relay, it reaches A sent on by C, and is
//! acknowledged on the first try.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md), datagrams.

use std::time::Duration;

use interop::packetd as support;
use support::{Address, Ether, Packetd, Station, bins, log_dir, log_says, spawn, tail};

/// A packetd station on the ether's 2m channel that answers ARNGLL within
/// a second and gives up after two more tries, with `security` in its
/// port's `arngll` block.
fn secured(callsign: &str, modem: &Address, security: &str) -> Station {
    Station::new(callsign, modem).port_with(
        "vhf",
        "2m",
        &format!("arngll {{\n    ack-timeout \"1s\"\n    retries 2\n    {security}\n}}"),
    )
}

/// A station as [`secured`] has it, unsecured.
fn plain_station(callsign: &str, modem: &Address) -> Station {
    secured(callsign, modem, "")
}

#[test]
fn an_arngll_message_from_one_packetd_reaches_the_other_directly_and_through_a_relay() {
    let dir = log_dir();
    let bins = bins();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let a = Packetd::start(&bins, &dir, "a", &plain_station("N7LEM", &ether.at));
    let b = Packetd::start(&bins, &dir, "b", &plain_station("VK2DOT", &ether.at));
    let _c = Packetd::start(&bins, &dir, "c", &plain_station("VK3XX", &ether.at));
    let a_client_socket = a.client.url();
    let b_client_socket = b.client.url();

    // A listens for ARNGLL datagrams, and says so before B sends.
    let recv_log = dir.join("a-recv.log");
    let _recv = spawn(
        &bins.call(),
        &[
            "--recv",
            "--protocol",
            "arngll",
            "--from",
            "N7LEM",
            "--port",
            "vhf",
            "--seconds",
            "20",
            "--client",
            &a_client_socket,
        ],
        &recv_log,
    );
    assert!(
        log_says(&recv_log, "listening for", Duration::from_secs(5)),
        "A's receiver never started: {}",
        tail(&recv_log)
    );

    // B sends one message to A.
    let (ok, _, stderr) = bins.place_call(&[
        "N7LEM",
        "--from",
        "VK2DOT",
        "--protocol",
        "arngll",
        "--port",
        "vhf",
        "--msg",
        "hello from B",
        "--client",
        &b_client_socket,
    ]);
    assert!(
        ok && stderr.contains("acknowledged by N7LEM on port vhf, try 1"),
        "B's message was not acknowledged:\nstderr: {stderr}\nA:\n{}\nB:\n{}",
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );

    // It reached A's receiver as sent, and B's node was answered on
    // the first try.
    assert!(
        log_says(
            &recv_log,
            "ARNGLL VK2DOT > N7LEM on port vhf: hello from B",
            Duration::from_secs(5)
        ),
        "the message did not reach A's receiver: {}\nA:\n{}",
        tail(&recv_log),
        tail(&dir.join("a.log"))
    );
    let b_log = dir.join("b.log");
    assert!(
        log_says(&b_log, "ARNGLL: acknowledged port=1 from=N7LEM tries=1", Duration::from_secs(5)),
        "B's node was not acknowledged on the first try:\n{}",
        tail(&dir.join("b.log"))
    );

    // B sends another through C as relay: C sends it on, so A
    // hears it sent on by C and acknowledges it on the first try.
    let (ok, _, stderr) = bins.place_call(&[
        "N7LEM",
        "--from",
        "VK2DOT",
        "--protocol",
        "arngll",
        "--port",
        "vhf",
        "--relay",
        "VK3XX",
        "--msg",
        "hello via C",
        "--client",
        &b_client_socket,
    ]);
    assert!(
        ok && stderr.contains("acknowledged by N7LEM on port vhf, try 1"),
        "B's message through C was not acknowledged:\nstderr: {stderr}\nB:\n{}\nC:\n{}",
        tail(&dir.join("b.log")),
        tail(&dir.join("c.log"))
    );
    assert!(
        log_says(
            &recv_log,
            "ARNGLL VK2DOT > N7LEM via VK3XX, from relay on port vhf: hello via C",
            Duration::from_secs(5)
        ),
        "the message did not reach A's receiver through C: {}\nA:\n{}\nC:\n{}",
        tail(&recv_log),
        tail(&dir.join("a.log")),
        tail(&dir.join("c.log"))
    );
    let c_log = dir.join("c.log");
    assert!(
        log_says(&c_log, "ARNGLL: acknowledged port=1 from=N7LEM tries=1", Duration::from_secs(5)),
        "C was not acknowledged by A on the first try:\n{}",
        tail(&c_log)
    );
}

#[test]
fn a_secured_arngll_message_crosses_between_two_packetd_sharing_a_key_and_an_unsecured_one_does_not()
 {
    let dir = log_dir();
    let bins = bins();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let sharing = |peer: &str, counter: &str| {
        std::fs::write(dir.join(counter), "0\n").unwrap();
        format!(
            r#"security {{
            counter-file "{}"
            key peer="{peer}" "000102030405060708090a0b0c0d0e0f"
        }}"#,
            dir.join(counter).display()
        )
    };
    let a = Packetd::start(
        &bins,
        &dir,
        "a",
        &secured("N7LEM", &ether.at, &sharing("VK2DOT", "a.counter")),
    );
    let b = Packetd::start(
        &bins,
        &dir,
        "b",
        &secured("VK2DOT", &ether.at, &sharing("N7LEM", "b.counter")),
    );
    let d = Packetd::start(&bins, &dir, "d", &plain_station("W1AW", &ether.at));
    let a_client_socket = a.client.url();
    assert_eq!(
        std::fs::read_to_string(dir.join("b.counter")).unwrap(),
        "1000\n",
        "B reserves its counter before it sends"
    );

    let recv_log = dir.join("a-recv.log");
    let _recv = spawn(
        &bins.call(),
        &[
            "--recv",
            "--protocol",
            "arngll",
            "--from",
            "N7LEM",
            "--port",
            "vhf",
            "--seconds",
            "20",
            "--client",
            &a_client_socket,
        ],
        &recv_log,
    );
    assert!(
        log_says(&recv_log, "listening for", Duration::from_secs(5)),
        "A's receiver never started: {}",
        tail(&recv_log)
    );

    let send = |from: &str, client_socket: &str, text: &str| {
        bins.place_call(&[
            "N7LEM",
            "--from",
            from,
            "--protocol",
            "arngll",
            "--port",
            "vhf",
            "--msg",
            text,
            "--client",
            client_socket,
        ])
    };

    // B shares a key with A, which asks it for a beacon first: its message
    // is heard and acknowledged on the second try.
    let (ok, _, stderr) = send("VK2DOT", &b.client.url(), "sealed by B");
    assert!(
        ok && stderr.contains("acknowledged by N7LEM on port vhf, try 2"),
        "B's message was not acknowledged:\nstderr: {stderr}\nA:\n{}\nB:\n{}",
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );
    assert!(
        log_says(
            &recv_log,
            "ARNGLL VK2DOT > N7LEM on port vhf: sealed by B",
            Duration::from_secs(5)
        ),
        "B's message did not reach A's receiver: {}\nA:\n{}",
        tail(&recv_log),
        tail(&dir.join("a.log"))
    );

    // D sends unsecured: A neither hears nor acknowledges it.
    let (_, _, stderr) = send("W1AW", &d.client.url(), "plain from D");
    assert!(
        stderr.contains("no acknowledgment from N7LEM after 3 tries"),
        "D's message was acknowledged:\nstderr: {stderr}\nA:\n{}",
        tail(&dir.join("a.log"))
    );
    assert!(
        !std::fs::read_to_string(&recv_log).unwrap_or_default().contains("plain from D"),
        "D's message reached A's receiver: {}",
        tail(&recv_log)
    );
}
