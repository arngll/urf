// SPDX-License-Identifier: MIT

//! A person calls, and a person answers.
//!
//! Design: [keyboard-to-keyboard](/docs/design/keyboard-to-keyboard.md)
//!
//! The whole of the epic in one test: two ukza on one ether, a
//! ttylinkd registered at a talk address on the first, an operator
//! attached to its terminal port, and a caller on the second reaching
//! them over AX.25.  The ukza binaries are found where `UKZA_BIN`
//! points; `tools/interop.sh` runs this.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A spawned child that is killed on drop, so a failing assertion
/// never leaves a station running.
struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

fn ukza_bin() -> PathBuf {
    let dir = PathBuf::from(
        std::env::var_os("UKZA_BIN")
            .unwrap_or_else(|| panic!("UKZA_BIN is not set; run these through tools/interop.sh")),
    );
    for binary in ["ukza", "ether", "call"] {
        assert!(
            dir.join(binary).is_file(),
            "UKZA_BIN={} holds no built {binary}; run tools/interop.sh",
            dir.display()
        );
    }
    dir
}

fn spawn(program: &Path, args: &[&str], log: &Path) -> ChildGuard {
    let out = std::fs::File::create(log).unwrap();
    let err = out.try_clone().unwrap();
    ChildGuard(
        Command::new(program)
            .args(args)
            .env("RUST_LOG", "info")
            .stdout(out)
            .stderr(err)
            .spawn()
            .unwrap_or_else(|e| panic!("spawn {}: {e}", program.display())),
    )
}

/// A port nothing is bound to, for a config that must name one.
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Wait for a line of `log` holding `what`, and give back the rest of
/// that line.
fn said(log: &Path, what: &str, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        let text = std::fs::read_to_string(log).unwrap_or_default();
        if let Some(rest) = text.lines().filter_map(|line| line.split_once(what)).next_back() {
            return rest.1.to_owned();
        }
        assert!(
            Instant::now() < deadline,
            "nothing said {what:?} within {timeout:?}; it said:\n{text}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn write_file(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, contents).unwrap();
    path
}

fn ukza_config(modem: &str, sessions: u16, callsign: &str) -> String {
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
}}
"#
    )
}

/// Read from `stream` until `wanted` has been seen, and give back
/// everything read.
fn read_until(stream: &mut TcpStream, wanted: &str, timeout: Duration) -> String {
    stream.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
    let deadline = Instant::now() + timeout;
    let mut seen = String::new();
    loop {
        let mut buf = [0u8; 4096];
        match stream.read(&mut buf) {
            Ok(0) => {}
            Ok(n) => seen.push_str(&String::from_utf8_lossy(&buf[..n])),
            Err(_) => {}
        }
        if seen.contains(wanted) {
            return seen;
        }
        assert!(
            Instant::now() < deadline,
            "the operator never saw {wanted:?} within {timeout:?}; it saw:\n{seen}"
        );
    }
}

#[test]
#[ignore = "stands a live ukza up: tools/interop.sh"]
fn a_caller_reaches_an_operator_at_the_keyboard() {
    let bin = ukza_bin();
    let dir = tempfile::tempdir().unwrap();
    let mut children: Vec<ChildGuard> = Vec::new();

    // One ether, on one channel, for both stations to hear.
    let ether_log = dir.path().join("ether.log");
    children.push(spawn(
        &bin.join("ether"),
        &["--listen", "127.0.0.1:0", "--channel", "2m"],
        &ether_log,
    ));
    let at = said(&ether_log, "is listening on ", Duration::from_secs(10));
    let at: SocketAddr = at.split_whitespace().next().unwrap().parse().unwrap();
    let modem = format!("http://{at}");

    // The station that answers, and the one that calls.
    let answering = free_port();
    let calling = free_port();
    for (callsign, sessions) in [("KZ2X", answering), ("W1AW", calling)] {
        let config = write_file(
            dir.path(),
            &format!("{}.kdl", callsign.to_lowercase()),
            &ukza_config(&modem, sessions, callsign),
        );
        let log = dir.path().join(format!("{}.log", callsign.to_lowercase()));
        children.push(spawn(&bin.join("ukza"), &[config.to_str().unwrap()], &log));
    }
    for port in [answering, calling] {
        let deadline = Instant::now() + Duration::from_secs(10);
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < deadline, "ukza is not serving sessions on {port}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    // ttylinkd answers at KZ2X-2 and takes operators on its own port.
    let terminals = free_port();
    let config = write_file(
        dir.path(),
        "ttylinkd.kdl",
        &format!(
            r#"
daemon {{
    address url "http://127.0.0.1:{answering}"
}}

talk {{
    address ax25 "KZ2X-2"
    at-once 1
    offer "*** call from"
    away "Nobody is at the keyboard.  Please leave mail."
    operator {{
        address tcp "127.0.0.1" {terminals}
    }}
}}
"#
        ),
    );
    let ttylinkd_log = dir.path().join("ttylinkd.log");
    children.push(spawn(
        Path::new(env!("CARGO_BIN_EXE_ttylinkd")),
        &[config.to_str().unwrap()],
        &ttylinkd_log,
    ));
    said(&ttylinkd_log, "ttylinkd answers at ", Duration::from_secs(10));

    // A person sits down at the keyboard.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut operator = loop {
        match TcpStream::connect(("127.0.0.1", terminals)) {
            Ok(stream) => break stream,
            Err(e) => {
                assert!(Instant::now() < deadline, "no operator port on {terminals}: {e}");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    };
    said(&ttylinkd_log, "attached a terminal from ", Duration::from_secs(10));

    // W1AW calls KZ2X-2 and says something.
    let caller = Command::new(bin.join("call"))
        .args([
            "KZ2X-2",
            "--from",
            "W1AW",
            "--protocol",
            "ax25",
            "--port",
            "vhf",
            "--sessions",
            &format!("http://127.0.0.1:{calling}"),
            "--send",
            "hello from W1AW",
            "--seconds",
            "20",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run call");

    // The offer names who is calling, and what they typed follows it.
    let offered = read_until(&mut operator, "*** call from", Duration::from_secs(40));
    assert!(
        offered.contains("*** call from W1AW"),
        "the offer says who is calling, so the operator can decide: {offered:?}"
    );
    operator.write_all(b"go ahead\r\n").expect("the operator answers");
    operator.flush().ok();
    let heard = read_until(&mut operator, "hello from W1AW", Duration::from_secs(40));
    assert!(
        heard.contains("hello from W1AW"),
        "what the caller typed reaches the operator: {heard:?}"
    );

    let out = caller.wait_with_output().expect("the call ends");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        stdout.contains("go ahead"),
        "what the operator typed reaches the caller: {stdout:?}\nttylinkd:\n{}",
        std::fs::read_to_string(&ttylinkd_log).unwrap_or_default()
    );

    drop(operator);
    drop(children);
}
