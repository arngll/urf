// SPDX-License-Identifier: ISC

//! Two stations whose radio is one TCP connection.
//!
//! LinBPQ's AXIP port can reach a peer over TCP instead of UDP: one end
//! connects (`TCP-Master`), the other listens (`TCP-Slave`), and each
//! frame crosses the stream as a KISS frame of its bytes and CRC.  Two
//! `ipmodemd` peered that way stand in for the two ends, and a call between
//! the two packetd behind them is made as it is over UDP.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md).

use std::time::Duration;

use interop::packetd as support;
use support::ax25_listen;
use support::{
    Address, Packetd, Station, bins, ipmodemd, listening, log_dir, log_says, say_and_hang_up, tail,
};

/// A station on one ipmodemd channel, at the modem on `modem`.
fn station_on(modem: &Address, callsign: &str) -> Station {
    Station::new(callsign, modem)
        .block("port \"tcp\" {\n    modem \"tw\"\n    channel \"link\"\n    rate 64000\n}\n")
}

#[test]
fn a_call_crosses_two_axudp_peered_over_tcp() {
    let dir = log_dir();
    let bins = bins();
    let (mut slave, a_modem) = ipmodemd::Config::serving()
        .tcp_listen("link", "VK2DOT", 0)
        .start(&bins, &dir.join("ipmodemd-a.log"));
    let stream = slave.bound("socket.link", Duration::from_secs(10)).port();
    let (_master, b_modem) = ipmodemd::Config::serving()
        .tcp_connect("link", "N7LEM", stream)
        .start(&bins, &dir.join("ipmodemd-b.log"));

    let a = Packetd::start(&bins, &dir, "a", &station_on(&a_modem, "N7LEM"));
    let b = Packetd::start(&bins, &dir, "b", &station_on(&b_modem, "VK2DOT"));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&a.sessions.url(), ax25_listen("N7LEM")));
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
            "ipmodemd A:\n{}\naxudp B:\n{}\nA:\n{}\nB:\n{}",
            tail(&dir.join("ipmodemd-a.log")),
            tail(&dir.join("ipmodemd-b.log")),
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
/// is one, connected to a channel `ipmodemd` serves as a KISS TNC would.
///
/// On this stream a frame is FEND, a command byte, the frame's bytes
/// with FEND and FESC escaped, and FEND, with no trailer: the command
/// byte's low nibble is 0 for a data frame and its high nibble the TNC
/// port.  The host's SABM reaches the station behind `ipmodemd`, and its
/// UA comes back the same way.
#[test]
fn a_kiss_host_on_axudp_is_answered_by_the_station_behind_it() {
    use std::io::{Read, Write};

    let dir = log_dir();
    let bins = bins();
    let (mut ipmodemd, modem) = ipmodemd::Config::serving()
        .kiss_listen("link", "VK2DOT", 0)
        .start(&bins, &dir.join("ipmodemd.log"));
    let kiss = ipmodemd.bound("socket.link", Duration::from_secs(10)).port();
    let packetd = Packetd::start(&bins, &dir, "packetd", &station_on(&modem, "N7LEM"));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(&packetd.sessions.url(), ax25_listen("N7LEM")));
    let _accepting = runtime.spawn(listener.accept());
    let log = dir.join("packetd.log");
    assert!(
        log_says(&log, "receive stream connected", Duration::from_secs(20)),
        "packetd never received from ipmodemd:\n{}",
        tail(&log)
    );

    let mut host = std::net::TcpStream::connect(("127.0.0.1", kiss)).unwrap();
    host.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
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
                tail(&dir.join("ipmodemd.log")),
                tail(&dir.join("packetd.log"))
            ),
        }
    }
    // UA, F set, from N7LEM to VK2DOT.
    assert_eq!(
        heard,
        b"\xc0\x00\xac\x96\x64\x88\x9e\xa8\x60\x9c\x6e\x98\x8a\x9a\x40\xe1\x73\xc0".to_vec(),
        "ipmodemd:\n{}\npacketd:\n{}",
        tail(&dir.join("ipmodemd.log")),
        tail(&dir.join("packetd.log"))
    );
}
