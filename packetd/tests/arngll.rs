// SPDX-License-Identifier: MIT

//! ARNGLL between ukza over the ether: a datagram sent by `call
//! --msg` from B reaches `call --recv` on A with the exact text, and
//! B's node is acknowledged by A's at the MAC on the first try;
//! sent through C as relay, it reaches A sent on by C, and is
//! acknowledged on the first try.
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md), datagrams.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

mod support;
use support::{free_ports, log_dir, plain, spawn, tail, wait_for_port, write_file};

/// A ukza station on the ether's 2m channel that answers ARNGLL within
/// a second and gives up after two more tries.
fn ukza_config(modem: &str, sessions: u16, callsign: &str) -> String {
    secured_config(modem, sessions, callsign, "")
}

/// A station as [`ukza_config`] has it, with `security` in its port's
/// `arngll` block.
fn secured_config(modem: &str, sessions: u16, callsign: &str, security: &str) -> String {
    format!(
        r#"
node {{
    callsign "{callsign}"
    hamaddr "{callsign}"
}}

sessions {{
    address tcp "127.0.0.1" {sessions}
}}

modem "tw" {{
    address url "{modem}"
}}

port "vhf" {{
    number 1
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
    arngll {{
        ack-timeout 1000
        retries 2
        {security}
    }}
}}
"#
    )
}

/// Wait until `log` has a line with `text` in it, for `for_at_most`.
fn wait_for_line(log: &Path, text: &str, for_at_most: Duration) -> bool {
    let deadline = Instant::now() + for_at_most;
    while Instant::now() < deadline {
        if std::fs::read_to_string(log)
            .unwrap_or_default()
            .contains(text)
        {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

#[test]
fn an_arngll_message_from_one_ukza_reaches_the_other_directly_and_through_a_relay() {
    let [ether_port, a_port, b_port, c_port] = free_ports::<4>();
    let ether_addr = format!("127.0.0.1:{ether_port}");
    let dir = log_dir();

    let _ether = spawn(
        Path::new(env!("CARGO_BIN_EXE_ether")),
        &["--listen", &ether_addr, "--channel", "2m"],
        &dir.join("ether.log"),
    );
    wait_for_port("ether", ether_port, Duration::from_secs(10));

    let modem = format!("http://{ether_addr}");
    let a_config = write_file(&dir, "a.kdl", &ukza_config(&modem, a_port, "N7LEM"));
    let b_config = write_file(&dir, "b.kdl", &ukza_config(&modem, b_port, "VK2DOT"));
    let c_config = write_file(&dir, "c.kdl", &ukza_config(&modem, c_port, "VK3XX"));
    let a_sessions = format!("http://127.0.0.1:{a_port}");
    let b_sessions = format!("http://127.0.0.1:{b_port}");
    let _a = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[a_config.to_str().unwrap()],
        &dir.join("a.log"),
    );
    let _b = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[b_config.to_str().unwrap()],
        &dir.join("b.log"),
    );
    let _c = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[c_config.to_str().unwrap()],
        &dir.join("c.log"),
    );
    wait_for_port("A", a_port, Duration::from_secs(10));
    wait_for_port("B", b_port, Duration::from_secs(10));
    wait_for_port("C", c_port, Duration::from_secs(10));

    // A listens for ARNGLL datagrams, and says so before B sends.
    let recv_log = dir.join("a-recv.log");
    let _recv = spawn(
        Path::new(env!("CARGO_BIN_EXE_call")),
        &[
            "--recv",
            "--protocol",
            "arngll",
            "--port",
            "1",
            "--seconds",
            "20",
            "--sessions",
            &a_sessions,
        ],
        &recv_log,
    );
    assert!(
        wait_for_line(&recv_log, "listening for", Duration::from_secs(5)),
        "A's receiver never started: {}",
        tail(&recv_log)
    );

    // B sends one message to A.
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "N7LEM",
            "--from",
            "VK2DOT",
            "--protocol",
            "arngll",
            "--port",
            "1",
            "--msg",
            "hello from B",
            "--sessions",
            &b_sessions,
        ])
        .output()
        .expect("run call");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.success() && stderr.contains("acknowledged by N7LEM on port 1, try 1"),
        "B's message was not acknowledged:\nstderr: {stderr}\nA:\n{}\nB:\n{}",
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );

    // It reached A's receiver as sent, and B's node was answered on
    // the first try.
    assert!(
        wait_for_line(
            &recv_log,
            "ARNGLL VK2DOT > N7LEM on port 1: hello from B",
            Duration::from_secs(5)
        ),
        "the message did not reach A's receiver: {}\nA:\n{}",
        tail(&recv_log),
        tail(&dir.join("a.log"))
    );
    let b_log = plain(&std::fs::read_to_string(dir.join("b.log")).unwrap());
    assert!(
        b_log.contains("ARNGLL: acknowledged") && b_log.contains("tries=1"),
        "B's node was not acknowledged on the first try:\n{}",
        tail(&dir.join("b.log"))
    );

    // B sends another through C as relay: C acknowledges it in A's
    // name on the first try, and sends it on, so A hears it sent on
    // by C.
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "N7LEM",
            "--from",
            "VK2DOT",
            "--protocol",
            "arngll",
            "--port",
            "1",
            "--relay",
            "VK3XX",
            "--msg",
            "hello via C",
            "--sessions",
            &b_sessions,
        ])
        .output()
        .expect("run call");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.success() && stderr.contains("acknowledged by N7LEM on port 1, try 1"),
        "B's message through C was not acknowledged:\nstderr: {stderr}\nB:\n{}\nC:\n{}",
        tail(&dir.join("b.log")),
        tail(&dir.join("c.log"))
    );
    assert!(
        wait_for_line(
            &recv_log,
            "ARNGLL VK2DOT > N7LEM via VK3XX outbound on port 1: hello via C",
            Duration::from_secs(5)
        ),
        "the message did not reach A's receiver through C: {}\nA:\n{}\nC:\n{}",
        tail(&recv_log),
        tail(&dir.join("a.log")),
        tail(&dir.join("c.log"))
    );
}

#[test]
#[ignore = "ukza-3fe.4"]
fn a_secured_arngll_message_crosses_between_two_ukza_sharing_a_key_and_an_unsecured_one_does_not() {
    let [ether_port, a_port, b_port, d_port] = free_ports::<4>();
    let ether_addr = format!("127.0.0.1:{ether_port}");
    let dir = log_dir();

    let _ether = spawn(
        Path::new(env!("CARGO_BIN_EXE_ether")),
        &["--listen", &ether_addr, "--channel", "2m"],
        &dir.join("ether.log"),
    );
    wait_for_port("ether", ether_port, Duration::from_secs(10));

    let modem = format!("http://{ether_addr}");
    let sharing = |peer: &str, counter: &str| {
        format!(
            r#"security {{
            counter-file "{}"
            key peer="{peer}" "000102030405060708090a0b0c0d0e0f"
        }}"#,
            dir.join(counter).display()
        )
    };
    let a_config = write_file(
        &dir,
        "a.kdl",
        &secured_config(&modem, a_port, "N7LEM", &sharing("VK2DOT", "a.counter")),
    );
    let b_config = write_file(
        &dir,
        "b.kdl",
        &secured_config(&modem, b_port, "VK2DOT", &sharing("N7LEM", "b.counter")),
    );
    let d_config = write_file(&dir, "d.kdl", &ukza_config(&modem, d_port, "W1AW"));
    let a_sessions = format!("http://127.0.0.1:{a_port}");
    let ukza = Path::new(env!("CARGO_BIN_EXE_ukza"));
    let _a = spawn(ukza, &[a_config.to_str().unwrap()], &dir.join("a.log"));
    let _b = spawn(ukza, &[b_config.to_str().unwrap()], &dir.join("b.log"));
    let _d = spawn(ukza, &[d_config.to_str().unwrap()], &dir.join("d.log"));
    wait_for_port("A", a_port, Duration::from_secs(10));
    wait_for_port("B", b_port, Duration::from_secs(10));
    wait_for_port("D", d_port, Duration::from_secs(10));
    assert_eq!(
        std::fs::read_to_string(dir.join("b.counter")).unwrap(),
        "1000\n",
        "B reserves its counter before it sends"
    );

    let recv_log = dir.join("a-recv.log");
    let _recv = spawn(
        Path::new(env!("CARGO_BIN_EXE_call")),
        &[
            "--recv",
            "--protocol",
            "arngll",
            "--port",
            "1",
            "--seconds",
            "20",
            "--sessions",
            &a_sessions,
        ],
        &recv_log,
    );
    assert!(
        wait_for_line(&recv_log, "listening for", Duration::from_secs(5)),
        "A's receiver never started: {}",
        tail(&recv_log)
    );

    let send = |from: &str, sessions: u16, text: &str| {
        Command::new(env!("CARGO_BIN_EXE_call"))
            .args([
                "N7LEM",
                "--from",
                from,
                "--protocol",
                "arngll",
                "--port",
                "1",
                "--msg",
                text,
                "--sessions",
                &format!("http://127.0.0.1:{sessions}"),
            ])
            .output()
            .expect("run call")
    };

    // B shares a key with A: its message is heard and acknowledged.
    let output = send("VK2DOT", b_port, "sealed by B");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.success() && stderr.contains("acknowledged by N7LEM on port 1, try 1"),
        "B's message was not acknowledged:\nstderr: {stderr}\nA:\n{}\nB:\n{}",
        tail(&dir.join("a.log")),
        tail(&dir.join("b.log"))
    );
    assert!(
        wait_for_line(
            &recv_log,
            "ARNGLL VK2DOT > N7LEM on port 1: sealed by B",
            Duration::from_secs(5)
        ),
        "B's message did not reach A's receiver: {}\nA:\n{}",
        tail(&recv_log),
        tail(&dir.join("a.log"))
    );

    // D sends unsecured: A neither hears nor acknowledges it.
    let output = send("W1AW", d_port, "plain from D");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        !output.status.success() && stderr.contains("no acknowledgment from N7LEM after 3 tries"),
        "D's message was acknowledged:\nstderr: {stderr}\nA:\n{}",
        tail(&dir.join("a.log"))
    );
    assert!(
        !std::fs::read_to_string(&recv_log)
            .unwrap_or_default()
            .contains("plain from D"),
        "D's message reached A's receiver: {}",
        tail(&recv_log)
    );
}
