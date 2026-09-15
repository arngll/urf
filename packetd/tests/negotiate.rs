// SPDX-License-Identifier: MIT

//! What two stations settle on before they speak, read off the wire:
//! the XID exchange, the SABM(E) that asks for what it settled, and the
//! modulus the link then runs at.  The state machine's own tests put
//! the negotiation to a hand-built peer; these put it to another ukza
//! over a port, and read the frames through the monitor, which is where
//! the law lives.
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md).

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use protocol::ax25::{ControlField, Modulus, UnnumberedKind};

mod support;
use support::{
    free_ports, listening, log_dir, parsed, serve_circuit, spawn, station, tail, unnumbered,
    wait_for_port, watch, write_file,
};

/// A ukza station on the ether's 2m channel that does AX.25 alone,
/// with whatever else the test has to say about it.
fn ukza_config(modem: &str, callsign: &str, extra: &str) -> String {
    format!(
        r#"
node {{
    callsign "{callsign}"
    hamaddr "{callsign}"
}}

modem "tw" {{
    address "{modem}"
}}

port "vhf" {{
    number 1
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}}
{extra}
"#
    )
}

/// Whether the caller's line is on the wire as an I-frame read at
/// `modulus`.  `call` ends what it sends with a carriage return, as a
/// station types it.
fn text_at(seen: &[usession::MonitoredFrame], modulus: Modulus) -> bool {
    parsed(seen, modulus).iter().any(|f| {
        matches!(f.control(), ControlField::I { .. })
            && f.pid() == Some(protocol::ax25::Pid::NoLayer3)
            && f.info().as_ref() == b"hello from the caller\r"
    })
}

/// The information of every XID frame the monitor saw.
fn xids(seen: &[usession::MonitoredFrame]) -> std::vec::Vec<bytes::Bytes> {
    parsed(seen, Modulus::Mod8)
        .iter()
        .filter(|f| {
            matches!(
                f.control(),
                ControlField::U {
                    kind: UnnumberedKind::Xid,
                    ..
                }
            )
        })
        .map(|f| f.info().clone())
        .collect()
}

/// A ukza each end of the ether, A listening and B calling, with the
/// frames B saw and what the call printed.
fn call_between(
    a_extra: &str,
    b_extra: &str,
) -> (std::vec::Vec<usession::MonitoredFrame>, String, String) {
    let [ether_port, a_port, b_port] = free_ports::<3>();
    let dir = log_dir();

    let _ether = spawn(
        Path::new(env!("CARGO_BIN_EXE_ether")),
        &[
            "--listen",
            &format!("127.0.0.1:{ether_port}"),
            "--channel",
            "2m",
        ],
        &dir.join("ether.log"),
    );
    wait_for_port("ether", ether_port, Duration::from_secs(10));

    let modem = format!("http://127.0.0.1:{ether_port}");
    let a_config = write_file(&dir, "a.kdl", &ukza_config(&modem, "N7LEM", a_extra));
    let b_config = write_file(&dir, "b.kdl", &ukza_config(&modem, "VK2DOT", b_extra));
    let _a = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[
            a_config.to_str().unwrap(),
            "--address",
            &modem,
            "--sessions",
            &format!("127.0.0.1:{a_port}"),
        ],
        &dir.join("a.log"),
    );
    let _b = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[
            b_config.to_str().unwrap(),
            "--address",
            &modem,
            "--sessions",
            &format!("127.0.0.1:{b_port}"),
        ],
        &dir.join("b.log"),
    );
    wait_for_port("A", a_port, Duration::from_secs(10));
    wait_for_port("B", b_port, Duration::from_secs(10));
    let a_sessions = format!("http://127.0.0.1:{a_port}");
    let b_sessions = format!("http://127.0.0.1:{b_port}");

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &a_sessions,
        usession::listen_request::Listen::Ax25(usession::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: std::vec![],
        }),
    ));
    let server = runtime.spawn(serve_circuit(
        listener,
        "hello from N7LEM",
        usession::Protocol::Ax25,
        Some(1),
        None,
    ));
    // Watching before the call, so the whole setup goes by.
    let mut frames = runtime.block_on(watch(&b_sessions));

    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "N7LEM",
            "--from",
            "VK2DOT",
            "--protocol",
            "ax25",
            "--port",
            "1",
            "--sessions",
            &b_sessions,
            "--send",
            "hello from the caller",
            "--seconds",
            "10",
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("connected to N7LEM"),
        "the call was not placed:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });

    let mut seen = std::vec::Vec::new();
    runtime.block_on(async {
        while let Ok(Some(frame)) =
            tokio::time::timeout(Duration::from_secs(2), frames.recv()).await
        {
            seen.push(frame);
        }
    });
    assert!(
        !seen.is_empty(),
        "the monitor reported nothing:\nA:\n{}\nB:\n{}",
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );
    (seen, stdout, stderr)
}

#[test]
fn two_ukza_negotiate_first_and_come_up_at_mod_128() {
    let (seen, stdout, _stderr) = call_between("", "");

    // Section 6.3.2 of the 2017 revision: the negotiation happens
    // before the connection is made.  So the XID goes first, its answer
    // settles the parameters and says both stations are v2.2, and the
    // SABME that follows asks for what they agreed to.
    let u = unnumbered(&seen);
    assert_eq!(
        u.iter().take(4).copied().collect::<std::vec::Vec<_>>(),
        std::vec![
            (UnnumberedKind::Xid, true),
            (UnnumberedKind::Xid, false),
            (UnnumberedKind::Sabme, true),
            (UnnumberedKind::Ua, false),
        ],
        "the XID each way, then the call and its answer: {u:?}"
    );

    // The link then runs at mod 128: the caller's line is on the air
    // as a mod-128 I-frame, and reading the same bytes as mod 8 does
    // not find it, the control field being one byte there and two
    // here.
    // What they settle on is on the wire: FI 0x82, GI 0x80, then 27
    // bytes of parameters -- classes of procedure with modulo 128,
    // the HDLC optional functions, a 2048-bit I field, a window of
    // seven, T1 3000 ms and N2 10.  Both ends propose the same, so
    // both agree to it.
    // Figure 4.5 says what every bit of these two fields must be, and
    // figure 4.6 what order the octets go in: the lowest-numbered bits
    // first.  So the classes are balanced ABM at bit 0 and half duplex
    // at bit 5, and the HDLC optional functions have extended address
    // (7) and implicit reject (1) in the first octet, the 16-bit FCS
    // (15), TEST (13) and modulo 128 (11) in the second, and
    // synchronous transmit (17) in the third.
    let expected: &[u8] = &[
        0x82, 0x80, 0x00, 0x1b, // FI, GI, and the group's length
        0x02, 0x02, 0x21, 0x00, // classes of procedure: ABM, half duplex
        0x03, 0x03, 0x82, 0xa8, 0x02, // HDLC optional functions, mod 128
        0x06, 0x04, 0x00, 0x00, 0x08, 0x00, // I field length we receive: 2048 bits
        0x08, 0x01, 0x07, // window we receive: 7
        0x09, 0x04, 0x00, 0x00, 0x0b, 0xb8, // acknowledgment timer: 3000 ms
        0x0a, 0x01, 0x0a, // retries: 10
    ];
    let xids = xids(&seen);
    assert_eq!(xids.len(), 2, "an XID each way: {xids:?}");
    assert_eq!(xids[0].as_ref(), expected, "the XID command");
    assert_eq!(xids[1].as_ref(), expected, "the XID response");

    // The link then runs at mod 128: the caller's line is on the air
    // as a mod-128 I-frame, and reading the same bytes as mod 8 does
    // not find it, the control field being one byte there and two
    // here.
    assert!(
        text_at(&seen, Modulus::Mod128),
        "the caller's line is not on the wire at mod 128"
    );
    assert!(
        !text_at(&seen, Modulus::Mod8),
        "the caller's line reads as mod 8, so the link did not come up at 128"
    );
    assert!(stdout.contains("hello from N7LEM"), "{stdout}");
}

#[test]
fn a_station_that_answers_at_mod_8_is_called_with_sabm() {
    // A is told the caller is v2.0, so it answers the XID saying it can
    // do modulo 8 and nothing more.  What both agree to is modulo 8, so
    // the caller asks for it with SABM: no refusal is needed, and no
    // SABME goes out to be refused.
    let (seen, stdout, _stderr) = call_between("peers {\n    \"VK2DOT\" \"v20\"\n}", "");

    let u = unnumbered(&seen);
    assert_eq!(
        u.iter().take(4).copied().collect::<std::vec::Vec<_>>(),
        std::vec![
            (UnnumberedKind::Xid, true),
            (UnnumberedKind::Xid, false),
            (UnnumberedKind::Sabm, true),
            (UnnumberedKind::Ua, false),
        ],
        "the XID each way, then the SABM and its answer: {u:?}"
    );
    assert!(
        !u.iter().any(|(kind, _)| *kind == UnnumberedKind::Sabme),
        "nothing asked for modulo 128, so nothing had to refuse it: {u:?}"
    );

    // And the link runs at mod 8, the other way round from the pair
    // that came up at 128.
    assert!(
        text_at(&seen, Modulus::Mod8),
        "the caller's line is not on the wire at mod 8"
    );
    assert!(stdout.contains("hello from N7LEM"), "{stdout}");
}
