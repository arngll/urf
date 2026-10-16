// SPDX-License-Identifier: ISC

//! Two-process boot test, daemon half.
//!
//! Design: [session-daemon](/docs/stationd/design/session-daemon.md).

use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use testkit::{ChildGuard, write_file};

fn write_config(dir: &Path, contents: &str) -> std::path::PathBuf {
    write_file(dir, "stationd.kdl", contents)
}

fn spawn_stationd(config: &Path) -> ChildGuard {
    spawn_stationd_with(&[], config)
}

fn spawn_stationd_with(flags: &[&str], config: &Path) -> ChildGuard {
    let mut args: Vec<&str> = flags.to_vec();
    let path = config.to_str().expect("a path in UTF-8");
    args.push(path);
    testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_stationd")),
        &args,
        &config.with_file_name("stationd.log"),
        &[],
    )
}

/// The daemon boots from a daemon-only config, reports readiness,
/// and exits cleanly on SIGTERM.
#[test]
fn daemon_boots_and_shuts_down_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
station {
    id "N7LEM"
}
"#,
    );

    let mut child = spawn_stationd(&config);
    child.says("stationd daemon up", Duration::from_secs(10));
    assert!(child.try_wait().is_none(), "daemon exited after reporting up");

    child.sigterm();
    let output = child.wait_exit(Duration::from_secs(5));
    assert!(
        output.status.success(),
        "daemon exit status: {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn daemon_stops_gracefully_when_signaled_while_it_reads_its_config() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("stationd.kdl");
    rustix::fs::mkfifoat(rustix::fs::CWD, &config, rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR)
        .unwrap();

    let child = spawn_stationd(&config);
    let fifo = testkit::wait::tried(Duration::from_secs(10), || {
        rustix::fs::open(
            &config,
            rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::NONBLOCK,
            rustix::fs::Mode::empty(),
        )
    })
    .expect("stationd opens its config");

    child.sigterm();
    let _ = std::fs::File::from(fifo).write_all(
        format!(
            "station {{\n    id \"N7LEM\"\n    storage \":memory:\"\n}}\nsessions {{\n    address unix \"{}\"\n}}\n",
            dir.path().join("stationd.sock").display()
        )
        .as_bytes(),
    );
    let output = child.wait_exit(Duration::from_secs(10));
    let stdout = testkit::process::plain(&String::from_utf8_lossy(&output.stdout));
    let said: Vec<&str> = stdout
        .lines()
        .filter_map(|line| line.split_once(" log: ")?.1.split_once(" log.target=\"stationd\""))
        .map(|(message, _)| message)
        .collect();
    assert_eq!(
        (output.status.code(), &said[said.len().saturating_sub(3)..]),
        (
            Some(0),
            &[
                "stationd daemon up: N7LEM — packetd not attached",
                "Shutdown signal received",
                "Shutdown complete."
            ][..]
        ),
        "status: {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The daemon attaches to the engine the operator names, dials out
/// through it and answers no callers; an engine that is not there
/// yet does not stop the daemon booting or shutting down cleanly.
#[test]
fn daemon_attaches_to_an_engine_that_is_not_answering() {
    let dir = tempfile::tempdir().unwrap();
    let engine_port =
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let config = write_config(
        dir.path(),
        &format!(
            r#"
station {{
    id "N7LEM"
}}
tnc {{
    address url "http://127.0.0.1:{engine_port}"
}}
"#
        ),
    );

    let mut child = spawn_stationd(&config);
    child.says("stationd daemon up: N7LEM — packetd at http://127.0.0.1:", Duration::from_secs(10));
    assert!(child.try_wait().is_none(), "daemon exited after reporting up");

    child.sigterm();
    let output = child.wait_exit(Duration::from_secs(5));
    assert!(
        output.status.success(),
        "daemon exit status: {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn check_says_what_the_daemon_would_run_and_exits() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
station {
    id "N7LEM"
}
sessions {
    address unix "/tmp/unused-sessions"
}
"#,
    );

    let output = spawn_stationd_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "station: N7LEM\ntnc: not attached\nsessions: unix /tmp/unused-sessions\n"
    );
}

#[test]
fn check_reports_a_bad_config_and_fails() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(dir.path(), "station {\n    locater \"FN20xx\"\n}\n");

    let output = spawn_stationd_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(r#"unknown key "locater" in station (did you mean "locator"?)"#),
        "{stderr}"
    );
}

#[test]
fn the_reference_config_passes_check() {
    let dir = tempfile::tempdir().unwrap();
    let examples = urf::config::reference::examples("stationd");
    assert_eq!(examples.len(), 1);
    let config = write_config(dir.path(), &examples[0]);

    let output = spawn_stationd_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "station: N7LEM\ntnc: http://127.0.0.1:9100\nsessions: unix /run/stationd/sessions.sock\n"
    );
}

#[test]
fn kz2x_passes_check() {
    let dir = tempfile::tempdir().unwrap();
    let config =
        write_config(dir.path(), include_str!("../../docs/stationd/stations/kz2x/stationd.kdl"));

    let output = spawn_stationd_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "station: KZ2X\ntnc: unix:/run/packetd/sessions.sock\nsessions: unix /run/stationd/sessions.sock\n"
    );
}

#[test]
fn check_says_what_kz2x_would_run() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_stationd"))
        .args([
            "--check",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/stationd/stations/kz2x/stationd.kdl"),
        ])
        .output()
        .unwrap();
    assert_eq!(
        (output.status.code(), String::from_utf8_lossy(&output.stdout).as_ref()),
        (
            Some(0),
            "station: KZ2X\ntnc: unix:/run/packetd/sessions.sock\nsessions: unix /run/stationd/sessions.sock\n"
        ),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn in_memory(services: &str) -> String {
    format!(
        "station {{\n    id \"N7LEM\"\n    storage \":memory:\"\n}}\nservices {{\n{services}}}\n"
    )
}

fn exited_cleanly(child: ChildGuard) {
    child.sigterm();
    let output = child.wait_exit(Duration::from_secs(10));
    assert!(
        output.status.success(),
        "stationd exit status: {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn stationd_serves_smtp_and_shuts_down_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        &in_memory(
            "    bbs {\n        smtp {\n            address tcp \"127.0.0.1\" 0\n        }\n    }\n",
        ),
    );
    let child = spawn_stationd(&config);
    let smtp_port = child.bound("SMTP", Duration::from_secs(10)).port();
    let mut smtp = testkit::wait::connect(smtp_port, Duration::from_secs(5));
    smtp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut greeting = [0; 64];
    let n = smtp.read(&mut greeting).unwrap();
    assert_eq!(&greeting[..n], b"220 N7LEM ubb SMTP Service Ready\r\n");
    exited_cleanly(child);
}

fn heard_until(stream: &mut std::net::TcpStream, needle: &str) {
    let mut heard = Vec::new();
    let mut buf = [0u8; 256];
    while !String::from_utf8_lossy(&heard).contains(needle) {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => {
                panic!("never heard {needle:?}; heard {:?}", String::from_utf8_lossy(&heard))
            }
            Ok(n) => heard.extend_from_slice(&buf[..n]),
        }
    }
}

#[test]
fn stationd_exits_on_sigterm_with_a_relay_session_holding_half_a_body() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        &in_memory("    relay {\n        address tcp \"127.0.0.1\" 0\n    }\n    bbs {\n    }\n"),
    );
    let child = spawn_stationd(&config);
    let relay_port = child.bound("Relay server", Duration::from_secs(10)).port();

    let mut relay = testkit::wait::connect(relay_port, Duration::from_secs(10));
    relay.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    relay.write_all(b"VK2DOT\r\nsecret\r\n").unwrap();
    heard_until(&mut relay, ">\r\n");
    relay.write_all(b"[FBB-7.0.10-FHB$]\r\nFB P VK2DOT NOAM N7LEM BID456 4 0\rF> 21\r").unwrap();
    heard_until(&mut relay, "FS +\r");
    relay.write_all(&[0x01, 0x10, b'F', b'i', b'f', b't', b'h', 0x00]).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    exited_cleanly(child);
}

#[test]
fn stationd_stops_gracefully_when_signaled_while_it_reads_a_certificate() {
    let dir = tempfile::tempdir().unwrap();
    let cert = dir.path().join("cert.pem");
    rustix::fs::mkfifoat(rustix::fs::CWD, &cert, rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR)
        .unwrap();
    let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let key = write_file(dir.path(), "key.pem", &certified.signing_key.serialize_pem());
    let config = write_config(
        dir.path(),
        &in_memory(&format!(
            "    bbs {{\n        smtp {{\n            address tcp \"127.0.0.1\" 0 {{\n                tls {{\n                    cert \"{}\"\n                    key \"{}\"\n                }}\n            }}\n        }}\n    }}\n",
            cert.display(),
            key.display()
        )),
    );

    let child = spawn_stationd(&config);
    let fifo = testkit::wait::tried(Duration::from_secs(10), || {
        rustix::fs::open(
            &cert,
            rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::NONBLOCK,
            rustix::fs::Mode::empty(),
        )
    })
    .expect("stationd opens the SMTP certificate");

    child.sigterm();
    let _ = std::fs::File::from(fifo).write_all(certified.cert.pem().as_bytes());
    let output = child.wait_exit(Duration::from_secs(10));
    let stdout = testkit::process::plain(&String::from_utf8_lossy(&output.stdout));
    let said: Vec<&str> = stdout
        .lines()
        .filter_map(|line| line.split_once(" log: ")?.1.split_once(" log.target=\"stationd\""))
        .map(|(message, _)| message)
        .collect();
    assert_eq!(
        (output.status.code(), &said[said.len().saturating_sub(3)..]),
        (
            Some(0),
            &[
                "stationd daemon up: N7LEM — packetd not attached",
                "Shutdown signal received",
                "Shutdown complete."
            ][..]
        ),
        "status: {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn stationd_refuses_two_services_at_one_callsign() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
station {
    id "N7LEM"
    storage ":memory:"
}
services {
    bbs {
        address ax25 "N7LEM-1"
    }
    chat {
        address ax25 "N7LEM-1"
    }
}
"#,
    );
    let output = spawn_stationd(&config).wait_exit(Duration::from_secs(5));
    assert!(!output.status.success(), "stationd must refuse a callsign two services claim");
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "Error: the BBS and chat are both configured at N7LEM-1\n"
    );
}

#[test]
fn stationd_refuses_a_packetd_address_that_is_not_an_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        "station {\n    id \"N7LEM\"\n}\ntnc {\n    address url \"not an endpoint\"\n}\n",
    );
    let output = spawn_stationd(&config).wait_exit(Duration::from_secs(10));
    assert!(!output.status.success(), "stationd must refuse an unusable packetd address");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("address url: 'not an endpoint' (not a gRPC endpoint"),
        "the error names what the operator wrote: {stderr}"
    );
}
