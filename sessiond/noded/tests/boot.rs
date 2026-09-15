// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Two-process boot test, application half.
//!
//! Design: [session-daemon](/docs/design/session-daemon.md), phase 2.
//!
//! noded boots from its own config file, serves telnet, SSH, HTTP,
//! and SMTP, and exits cleanly on SIGTERM; it rejects daemon
//! sections.  The daemon half of the boot test lives in the usrv
//! package.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A spawned child that is killed on drop, so a failing assertion
/// never leaks a live process.
struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn id(&self) -> u32 {
        self.0.as_ref().expect("child present").id()
    }

    /// Wait for exit, collecting output; kills the child on timeout.
    fn wait_exit(mut self, timeout: Duration) -> std::process::Output {
        let mut child = self.0.take().expect("child present");
        let deadline = Instant::now() + timeout;
        loop {
            match child.try_wait().expect("try_wait") {
                Some(_) => return child.wait_with_output().expect("collect output"),
                None if Instant::now() >= deadline => {
                    child.kill().ok();
                    let out = child.wait_with_output().expect("collect output");
                    panic!(
                        "process did not exit within {timeout:?}; stderr: {}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                }
                None => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            child.kill().ok();
            child.wait().ok();
        }
    }
}

fn write_config(dir: &std::path::Path, contents: &str) -> std::path::PathBuf {
    let path = dir.join("noded.kdl");
    std::fs::File::create(&path).unwrap().write_all(contents.as_bytes()).unwrap();
    path
}

fn spawn_noded(config: &std::path::Path) -> ChildGuard {
    spawn_noded_with(&[], config)
}

fn spawn_noded_with(flags: &[&str], config: &std::path::Path) -> ChildGuard {
    ChildGuard(Some(
        Command::new(env!("CARGO_BIN_EXE_noded"))
            .args(flags)
            .arg(config)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn noded"),
    ))
}

fn sigterm(child: &ChildGuard) {
    let status =
        Command::new("kill").args(["-TERM", &child.id().to_string()]).status().expect("run kill");
    assert!(status.success(), "kill -TERM failed");
}

/// Ask the kernel for `N` distinct free ports.
///
/// All listeners are held simultaneously so the returned ports are
/// pairwise distinct; they are released just before the server binds
/// them, which is the standard loopback-test idiom.
fn free_ports<const N: usize>() -> [u16; N] {
    let listeners: Vec<TcpListener> =
        (0..N).map(|_| TcpListener::bind("127.0.0.1:0").unwrap()).collect();
    let mut ports = [0u16; N];
    for (port, listener) in ports.iter_mut().zip(&listeners) {
        *port = listener.local_addr().unwrap().port();
    }
    ports
}

/// Connect to `port`, retrying until the server is up.
fn connect(port: u16, timeout: Duration) -> TcpStream {
    let deadline = Instant::now() + timeout;
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(stream) => return stream,
            Err(e) if Instant::now() >= deadline => {
                panic!("no listener on port {port} within {timeout:?}: {e}")
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Read whatever the server sends first, up to `timeout`.
fn read_greeting(stream: &mut TcpStream, timeout: Duration) -> Vec<u8> {
    stream.set_read_timeout(Some(timeout)).unwrap();
    let mut buf = [0u8; 1024];
    let n = stream.read(&mut buf).expect("read greeting");
    buf[..n].to_vec()
}

/// noded boots, serves telnet/SSH/HTTP/SMTP, and exits cleanly on
/// SIGTERM.
#[test]
fn noded_boots_serves_and_shuts_down_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let [telnet_port, ssh_port, http_port, smtp_port] = free_ports::<4>();
    let config = write_config(
        dir.path(),
        &format!(
            r#"
identity {{
    node_id "N7LEM"
}}
storage {{
    sqlite_data_dir "{}"
}}
services {{
    telnet {{
        tcp "127.0.0.1" {telnet_port}
    }}
    ssh {{
        tcp "127.0.0.1" {ssh_port}
    }}
    http {{
        tcp "127.0.0.1" {http_port}
    }}
    mail {{
        smtp {{
            tcp "127.0.0.1" {smtp_port}
        }}
    }}
}}
"#,
            data_dir.display()
        ),
    );

    let child = spawn_noded(&config);

    // Telnet answers with IAC negotiation (0xFF ...) immediately.
    let mut telnet = connect(telnet_port, Duration::from_secs(10));
    let greeting = read_greeting(&mut telnet, Duration::from_secs(5));
    assert_eq!(greeting.first(), Some(&0xFF), "expected telnet IAC, got: {greeting:02x?}");

    // SSH sends its version string.
    let mut ssh = connect(ssh_port, Duration::from_secs(10));
    let greeting = read_greeting(&mut ssh, Duration::from_secs(5));
    assert!(greeting.starts_with(b"SSH-2.0-"), "expected SSH version string, got: {greeting:?}");

    // HTTP serves the status page.
    let mut http = connect(http_port, Duration::from_secs(5));
    http.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").unwrap();
    let mut response = String::new();
    http.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    http.read_to_string(&mut response).expect("read HTTP response");
    assert!(response.starts_with("HTTP/1.1 200"), "expected 200, got: {response:.120}");

    // SMTP greets with 220.
    let mut smtp = connect(smtp_port, Duration::from_secs(5));
    let greeting = read_greeting(&mut smtp, Duration::from_secs(5));
    assert!(greeting.starts_with(b"220"), "expected SMTP 220, got: {greeting:?}");

    sigterm(&child);
    let output = child.wait_exit(Duration::from_secs(10));
    assert!(
        output.status.success(),
        "noded exit status: {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// noded rejects a config with daemon sections.
#[test]
fn noded_rejects_daemon_config() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
identity {
    node_id "N7LEM"
}
tnc_emu_port {
    pty_path "/tmp/unused-tnc"
}
"#,
    );

    let child = spawn_noded(&config);
    let output = child.wait_exit(Duration::from_secs(5));
    assert!(!output.status.success(), "noded must reject daemon sections");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("tnc_emu"), "error names the offending section, got: {stderr}");
}

/// noded accepts a spawn service: a caller reaching its callsign
/// runs the program.
#[test]
fn noded_accepts_a_spawn_service() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let [telnet_port] = free_ports::<1>();
    let config = write_config(
        dir.path(),
        &format!(
            r#"
identity {{
    node_id "N7LEM"
}}
storage {{
    sqlite_data_dir "{}"
}}
services {{
    telnet {{
        tcp "127.0.0.1" {telnet_port}
    }}
    spawn "WX" {{
        command "/bin/cat"
        address {{
            ax25 "N7LEM-3"
        }}
    }}
}}
"#,
            data_dir.display()
        ),
    );

    let child = spawn_noded(&config);
    // Reaching the telnet listener proves the config was accepted
    // and the station is up.
    let mut telnet = connect(telnet_port, Duration::from_secs(10));
    let greeting = read_greeting(&mut telnet, Duration::from_secs(5));
    assert_eq!(greeting.first(), Some(&0xFF), "expected telnet IAC, got: {greeting:02x?}");

    sigterm(&child);
    let output = child.wait_exit(Duration::from_secs(10));
    assert!(
        output.status.success(),
        "noded exit status: {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Two services cannot answer at one callsign.
#[test]
fn noded_rejects_two_services_at_one_callsign() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
identity {
    node_id "N7LEM"
}
services {
    mail {
        address {
            ax25 "N7LEM-1"
        }
    }
    chat {
        address {
            ax25 "N7LEM-1"
        }
    }
}
"#,
    );

    let child = spawn_noded(&config);
    let output = child.wait_exit(Duration::from_secs(5));
    assert!(!output.status.success(), "noded must reject a conflicting callsign");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("N7LEM-1") && stderr.contains("both configured"),
        "error names the conflict, got: {stderr}"
    );
}

/// A station whose engine is not there still serves everything that
/// does not need it, and still shuts down cleanly.  The attachment
/// keeps trying in the background rather than taking the station
/// down with it.
#[test]
fn noded_boots_with_an_engine_that_is_not_answering() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let [telnet_port, engine_port] = free_ports::<2>();
    let config = write_config(
        dir.path(),
        &format!(
            r#"
identity {{
    node_id "N7LEM"
}}
engine {{
    address "http://127.0.0.1:{engine_port}"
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

    let child = spawn_noded(&config);
    let mut telnet = connect(telnet_port, Duration::from_secs(10));
    let greeting = read_greeting(&mut telnet, Duration::from_secs(5));
    assert_eq!(greeting.first(), Some(&0xFF), "expected telnet IAC, got: {greeting:02x?}");

    sigterm(&child);
    let output = child.wait_exit(Duration::from_secs(10));
    assert!(
        output.status.success(),
        "noded exit status: {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// An engine address that is not an endpoint stops the station at
/// startup, naming what the operator wrote.
#[test]
fn noded_rejects_an_engine_address_that_is_not_an_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
identity {
    node_id "N7LEM"
}
engine {
    address "not an endpoint"
}
"#,
    );

    let child = spawn_noded(&config);
    let output = child.wait_exit(Duration::from_secs(10));
    assert!(!output.status.success(), "noded must reject an unusable engine address");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("engine.address: 'not an endpoint' (not a gRPC endpoint"),
        "error names what the operator wrote, got: {stderr}"
    );
}

#[test]
fn check_says_what_noded_would_run_and_exits() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
identity {
    node_id "N7LEM"
}
services {
    telnet {
        tcp "127.0.0.1" 8010
    }
}
"#,
    );

    let output = spawn_noded_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "identity: N7LEM\nengine: not attached\ntelnet: 127.0.0.1:8010\n"
    );
    assert!(std::net::TcpStream::connect(("127.0.0.1", 8010)).is_err(), "nothing was started");
}

#[test]
fn check_reports_a_daemon_section_and_fails() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        "identity {\n    node_id \"N7LEM\"\n}\ntnc_emu_port {\n    pty_path \"/tmp/x\"\n}\n",
    );

    let output = spawn_noded_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("tnc_emu"), "{stderr}");
}

#[test]
#[ignore]
fn the_reference_config_passes_check() {
    let dir = tempfile::tempdir().unwrap();
    let examples = usrv::config::reference::examples("noded");
    assert_eq!(examples.len(), 1);
    let config = write_config(dir.path(), &examples[0]);

    let output = spawn_noded_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        [
            "identity: N7LEM",
            "engine: http://127.0.0.1:9100",
            "tls: self-signed certificate",
            "node: answers at LEM (quality 200)",
            "telnet: 127.0.0.1:8010",
            "ssh: [::]:8022",
            "http: [::]:8080",
            "finger: 127.0.0.1:79",
            "bbs: answers at N7LEM-1, LEMBBS (quality 200)",
            "smtp: 127.0.0.1:2525",
            "pop3: 127.0.0.1:1110",
            "ftp: 127.0.0.1:2121 (passive 50000-50100)",
            "abtp: answers at N7LEM-3",
            "forward: VK2DOT every 600s by ABTP at VK2DOT-3 over AX.25 port 1",
            "forward: W1AW every 3600s by FBB over NET/ROM",
            "chat: answers at N7LEM-2, LEMCHT (quality 255)",
            "relay: 127.0.0.1:8772",
            "spawn WX: /usr/local/bin/wx --raw, answers at N7LEM-4",
            "aprs: N7LEM-9, APRS-IS at rotate.aprs2.net:14580",
            "",
        ]
        .join("\n")
    );
}
