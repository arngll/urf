// SPDX-License-Identifier: ISC

//! Two stations whose radio is one TCP connection.
//!
//! LinBPQ's AXIP port can reach a peer over TCP instead of UDP: one end
//! connects (`TCP-Master`), the other listens (`TCP-Slave`), and each
//! frame crosses the stream as a KISS frame of its bytes and CRC.  Two
//! `axudp` peered that way stand in for the two ends, and a call between
//! the two packetd behind them is made as it is over UDP (ukza-mho.3).
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md).

use std::time::Duration;

mod support;
use support::{
    Address, Packetd, Station, bins, free_ports, listening, log_dir, say_and_hang_up, spawn,
    station, tail, wait_for_port,
};

/// A station on one axudp channel, at the modem on `modem`.
fn station_on(modem: u16, callsign: &str) -> Station {
    Station::new(callsign, &modem_at(modem))
        .block("port \"tcp\" {\n    modem \"tw\"\n    channel \"link\"\n    rate 64000\n}\n")
}

/// The modem `axudp` serves on `port`.
fn modem_at(port: u16) -> Address {
    Address::Tcp(std::net::SocketAddr::from(([127, 0, 0, 1], port)))
}

#[test]
fn a_call_crosses_two_axudp_peered_over_tcp() {
    let dir = log_dir();
    let bins = bins();
    let [stream, a_modem, b_modem] = free_ports::<3>();
    let axudp = bins.bin("axudp");
    let listen_at = format!("link=127.0.0.1:{stream}");
    let a_modem_at = format!("127.0.0.1:{a_modem}");
    let b_modem_at = format!("127.0.0.1:{b_modem}");
    let _slave = spawn(
        &axudp,
        &["--listen", &a_modem_at, "--tcp-listen", &listen_at],
        &dir.join("axudp-a.log"),
    );
    wait_for_port("axudp", a_modem, Duration::from_secs(10));
    let _master = spawn(
        &axudp,
        &["--listen", &b_modem_at, "--tcp-connect", &listen_at],
        &dir.join("axudp-b.log"),
    );
    wait_for_port("axudp", b_modem, Duration::from_secs(10));

    let a = Packetd::start(&bins, &dir, "a", &station_on(a_modem, "N7LEM"));
    let b = Packetd::start(&bins, &dir, "b", &station_on(b_modem, "VK2DOT"));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &a.sessions.url(),
        packet_api::listen_request::Listen::Ax25(packet_api::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: vec![],
        }),
    ));
    let server = runtime.spawn(say_and_hang_up(listener, "N7LEM over TCP"));

    let (_, stdout, stderr) = bins.place_call(&[
        "N7LEM",
        "--from",
        "VK2DOT",
        "--protocol",
        "ax25",
        "--port",
        "tcp",
        "--sessions",
        &b.sessions.url(),
        "--seconds",
        "30",
    ]);
    let logs = || {
        format!(
            "axudp A:\n{}\naxudp B:\n{}\nA:\n{}\nB:\n{}",
            tail(&dir.join("axudp-a.log")),
            tail(&dir.join("axudp-b.log")),
            tail(&dir.join("a.log")),
            tail(&dir.join("b.log")),
        )
    };
    assert!(
        stdout.contains("N7LEM over TCP"),
        "the greeting did not cross:\nstdout: {stdout}\nstderr: {stderr}\n{}",
        logs()
    );
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the server finishes")
            .unwrap();
    });
}

/// A KISS host, as JNOS's `winrpr` or a client of Direwolf's KISS port
/// is one, connected to a channel `axudp` serves as a KISS TNC would.
///
/// On this stream a frame is FEND, a command byte, the frame's bytes
/// with FEND and FESC escaped, and FEND, with no trailer: the command
/// byte's low nibble is 0 for a data frame and its high nibble the TNC
/// port.  The host's SABM reaches the station behind `axudp`, and its
/// UA comes back the same way.
#[test]
fn a_kiss_host_on_axudp_is_answered_by_the_station_behind_it() {
    use std::io::{Read, Write};

    let dir = log_dir();
    let bins = bins();
    let [kiss, modem] = free_ports::<2>();
    let serve_at = format!("127.0.0.1:{modem}");
    let _axudp = spawn(
        &bins.bin("axudp"),
        &[
            "--listen",
            &serve_at,
            "--kiss-listen",
            &format!("link=127.0.0.1:{kiss}"),
        ],
        &dir.join("axudp.log"),
    );
    wait_for_port("axudp", modem, Duration::from_secs(10));
    let packetd = Packetd::start(&bins, &dir, "packetd", &station_on(modem, "N7LEM"));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _listener = runtime.block_on(listening(
        &packetd.sessions.url(),
        packet_api::listen_request::Listen::Ax25(packet_api::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: vec![],
        }),
    ));

    let mut host = std::net::TcpStream::connect(("127.0.0.1", kiss)).unwrap();
    host.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    // TXDELAY first, as a host sets its TNC up: a command, not a frame.
    host.write_all(b"\xc0\x01\x32\xc0").unwrap();
    // SABM, P set, from VK2DOT to N7LEM.
    host.write_all(b"\xc0\x00\x9c\x6e\x98\x8a\x9a\x40\xe0\xac\x96\x64\x88\x9e\xa8\x61\x3f\xc0")
        .unwrap();

    let mut heard = Vec::new();
    let mut byte = [0u8; 1];
    while heard.len() < 2 || heard.last() != Some(&0xc0) {
        match host.read(&mut byte) {
            Ok(1) => heard.push(byte[0]),
            other => panic!(
                "the stream ended with {other:?} after {heard:02x?}\naxudp:\n{}\npacketd:\n{}",
                tail(&dir.join("axudp.log")),
                tail(&dir.join("packetd.log"))
            ),
        }
    }
    // UA, F set, from N7LEM to VK2DOT.
    assert_eq!(
        heard,
        b"\xc0\x00\xac\x96\x64\x88\x9e\xa8\x60\x9c\x6e\x98\x8a\x9a\x40\xe1\x73\xc0".to_vec(),
        "axudp:\n{}\npacketd:\n{}",
        tail(&dir.join("axudp.log")),
        tail(&dir.join("packetd.log"))
    );
}
