// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! A call through a live ukza reaches the node prompt.
//!
//! Design: [session-daemon](/docs/design/session-daemon.md), phase 5.
//!
//! Two ukza instances share one `ether` channel — a modem with no
//! radio in it — and noded attaches to one of them.  A call placed
//! from the other with ukza's `call` must reach noded's node prompt,
//! and a command the node does not know must be refused by the node.
//! The ukza binaries are found where `UKZA_BIN` points; without it
//! the test says so and does nothing.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A spawned child that is killed on drop, so a failing assertion
/// never leaks a live process.
struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

/// Ask the kernel for `N` distinct free ports.
fn free_ports<const N: usize>() -> [u16; N] {
    let listeners: Vec<TcpListener> =
        (0..N).map(|_| TcpListener::bind("127.0.0.1:0").unwrap()).collect();
    let mut ports = [0u16; N];
    for (port, listener) in ports.iter_mut().zip(&listeners) {
        *port = listener.local_addr().unwrap().port();
    }
    ports
}

/// Wait until something answers on `port`.
fn wait_for_port(what: &str, port: u16, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(_) => return,
            Err(e) if Instant::now() >= deadline => {
                panic!("{what} is not listening on port {port} after {timeout:?}: {e}")
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn write_file(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::File::create(&path).unwrap().write_all(contents.as_bytes()).unwrap();
    path
}

/// A ukza station on the ether's 2m channel.
fn ukza_config(callsign: &str) -> String {
    format!(
        r#"
node {{
    callsign "{callsign}"
    hamaddr "{callsign}"
}}

port "vhf" {{
    number 1
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}}
"#
    )
}

fn spawn(program: &Path, args: &[&str]) -> ChildGuard {
    ChildGuard(
        Command::new(program)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("spawn {}: {e}", program.display())),
    )
}

/// Spawn noded, keeping what it logs for the diagnosis of a failure.
fn spawn_noded(config: &Path) -> (ChildGuard, Arc<Mutex<Vec<String>>>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_noded"))
        .arg(config)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn noded");
    let stdout = child.stdout.take().expect("stdout piped");
    let logged = Arc::new(Mutex::new(Vec::new()));
    let sink = logged.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            sink.lock().unwrap().push(line);
        }
    });
    (ChildGuard(child), logged)
}

#[test]
fn a_call_through_a_live_ukza_reaches_the_node_prompt() {
    let Some(bin) = std::env::var_os("UKZA_BIN") else {
        eprintln!("UKZA_BIN is not set: skipping the call through a live ukza");
        return;
    };
    let bin = PathBuf::from(bin);
    let dir = tempfile::tempdir().unwrap();
    let [ether_port, a_port, b_port, telnet_port] = free_ports::<4>();

    let _ether = spawn(
        &bin.join("ether"),
        &["--listen", &format!("127.0.0.1:{ether_port}"), "--channel", "2m"],
    );
    wait_for_port("ether", ether_port, Duration::from_secs(10));

    let modem = format!("http://127.0.0.1:{ether_port}");
    let a_config = write_file(dir.path(), "a.kdl", &ukza_config("N7LEM"));
    let b_config = write_file(dir.path(), "b.kdl", &ukza_config("VK2DOT"));
    let _a = spawn(
        &bin.join("ukza"),
        &[
            a_config.to_str().unwrap(),
            "--address",
            &modem,
            "--sessions",
            &format!("127.0.0.1:{a_port}"),
        ],
    );
    let _b = spawn(
        &bin.join("ukza"),
        &[
            b_config.to_str().unwrap(),
            "--address",
            &modem,
            "--sessions",
            &format!("127.0.0.1:{b_port}"),
        ],
    );
    wait_for_port("ukza N7LEM", a_port, Duration::from_secs(10));
    wait_for_port("ukza VK2DOT", b_port, Duration::from_secs(10));

    let data_dir = dir.path().join("data");
    let noded_config = write_file(
        dir.path(),
        "noded.kdl",
        &format!(
            r#"
identity {{
    node_id "N7LEM"
}}
engine {{
    address "http://127.0.0.1:{a_port}"
}}
storage {{
    sqlite_data_dir "{}"
}}
services {{
    telnet {{
        tcp "127.0.0.1" {telnet_port}
    }}
}}
"#,
            data_dir.display()
        ),
    );
    let (_noded, logged) = spawn_noded(&noded_config);
    wait_for_port("noded", telnet_port, Duration::from_secs(20));

    // The listeners register after noded is up, so the first call
    // may find nobody answering; keep calling until one is taken.
    let deadline = Instant::now() + Duration::from_secs(30);
    let (stdout, stderr) = loop {
        let output = Command::new(bin.join("call"))
            .args([
                "N7LEM",
                "--from",
                "VK2DOT",
                "--sessions",
                &format!("http://127.0.0.1:{b_port}"),
                "--send",
                "BOGUSCMD",
                "--seconds",
                "3",
            ])
            .output()
            .expect("run call");
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        if output.status.success() && stdout.contains("N7LEM > ") {
            break (stdout, stderr);
        }
        if Instant::now() >= deadline {
            panic!(
                "no call reached the node prompt within 30s\ncall stdout: {stdout:?}\ncall stderr: {stderr}\nnoded said:\n{}",
                logged.lock().unwrap().join("\n")
            );
        }
        std::thread::sleep(Duration::from_millis(500));
    };

    assert!(stdout.contains("N7LEM > "), "no prompt in {stdout:?} ({stderr})");
    assert!(stdout.contains("Unknown command"), "the node did not refuse BOGUSCMD: {stdout:?}");
}
