// SPDX-License-Identifier: MIT

//! Two-process boot test, daemon half.
//!
//! Design: [session-daemon](/docs/design/session-daemon.md), phase 2.
//!
//! The usrv binary is the session daemon: it boots from a config
//! containing only daemon sections, and it rejects application
//! sections — those belong in noded.kdl.  The application half of
//! the boot test lives in the noded package.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A spawned child that is killed on drop, so a failing assertion
/// never leaks a live process.
struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn id(&self) -> u32 {
        self.0.as_ref().expect("child present").id()
    }

    fn try_wait(&mut self) -> Option<std::process::ExitStatus> {
        self.0.as_mut().expect("child present").try_wait().expect("try_wait")
    }

    fn take_stdout(&mut self) -> std::process::ChildStdout {
        self.0.as_mut().expect("child present").stdout.take().expect("stdout piped")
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
    let path = dir.join("usrv.kdl");
    std::fs::File::create(&path).unwrap().write_all(contents.as_bytes()).unwrap();
    path
}

fn spawn_usrv(config: &std::path::Path) -> ChildGuard {
    spawn_usrv_with(&[], config)
}

fn spawn_usrv_with(flags: &[&str], config: &std::path::Path) -> ChildGuard {
    ChildGuard(Some(
        Command::new(env!("CARGO_BIN_EXE_usrv"))
            .args(flags)
            .arg(config)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn usrv"),
    ))
}

fn sigterm(child: &ChildGuard) {
    let status =
        Command::new("kill").args(["-TERM", &child.id().to_string()]).status().expect("run kill");
    assert!(status.success(), "kill -TERM failed");
}

/// Read the child's stdout until a line containing `needle` appears.
///
/// The reader runs on its own thread so the wait has a timeout.
fn wait_for_line(stdout: std::process::ChildStdout, needle: &'static str, timeout: Duration) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            match line {
                Ok(line) => {
                    let found = line.contains(needle);
                    if tx.send(line).is_err() || found {
                        return;
                    }
                }
                Err(_) => return,
            }
        }
    });
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(line) => {
                if line.contains(needle) {
                    return;
                }
                seen.push(line);
            }
            Err(_) => panic!("'{needle}' not seen within {timeout:?}; stdout so far: {seen:#?}"),
        }
    }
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
    callsign "N7LEM"
}
"#,
    );

    let mut child = spawn_usrv(&config);
    wait_for_line(child.take_stdout(), "usrv daemon up", Duration::from_secs(10));
    assert!(child.try_wait().is_none(), "daemon exited after reporting up");

    sigterm(&child);
    let output = child.wait_exit(Duration::from_secs(5));
    assert!(
        output.status.success(),
        "daemon exit status: {:?}; stderr: {}",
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
    callsign "N7LEM"
}}
tnc {{
    address url "http://127.0.0.1:{engine_port}"
}}
"#
        ),
    );

    let mut child = spawn_usrv(&config);
    wait_for_line(
        child.take_stdout(),
        "usrv daemon up: N7LEM — engine at http://127.0.0.1:",
        Duration::from_secs(10),
    );
    assert!(child.try_wait().is_none(), "daemon exited after reporting up");

    sigterm(&child);
    let output = child.wait_exit(Duration::from_secs(5));
    assert!(
        output.status.success(),
        "daemon exit status: {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The daemon rejects a config with application sections, naming
/// them.
#[test]
fn daemon_rejects_application_config() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
station {
    callsign "N7LEM"
}
services {
    telnet {
        address tcp "127.0.0.1" 0
    }
}
"#,
    );

    let child = spawn_usrv(&config);
    let output = child.wait_exit(Duration::from_secs(5));
    assert!(!output.status.success(), "daemon must reject application sections");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("configures application sections") && stderr.contains("telnet"),
        "error names the offending section, got: {stderr}"
    );
}

/// The daemon rejects spawn services: nothing consumes them until
/// phase 4.
#[test]
fn daemon_rejects_spawn_config() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
station {
    callsign "N7LEM"
}
services {
    spawn "ECHO" {
        command "/bin/true"
    }
}
"#,
    );

    let child = spawn_usrv(&config);
    let output = child.wait_exit(Duration::from_secs(5));
    assert!(!output.status.success(), "daemon must reject spawn services");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("configures application sections") && stderr.contains("spawn services"),
        "error names spawn services, got: {stderr}"
    );
}

#[test]
fn check_says_what_the_daemon_would_run_and_exits() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
station {
    callsign "N7LEM"
}
tnc_emu_port {
    mode "TNC2"
    pty_path "/tmp/unused-tnc"
}
"#,
    );

    let output = spawn_usrv_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "station: N7LEM\ntnc: not attached\ntnc_emu: TNC2 on /tmp/unused-tnc (streams 1)\n"
    );
}

#[test]
fn check_reports_a_bad_config_and_fails() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(dir.path(), "station {\n    callsig \"N7LEM\"\n}\n");

    let output = spawn_usrv_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(r#"unknown key "callsig" in station (did you mean "callsign"?)"#),
        "{stderr}"
    );

    let config = write_config(
        dir.path(),
        "station {\n    callsign \"N7LEM\"\n}\nservices {\n    bbs { }\n}\n",
    );
    let output = spawn_usrv_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("configures application sections (mail)"), "{stderr}");
}

#[test]
fn the_reference_config_passes_check() {
    let dir = tempfile::tempdir().unwrap();
    let examples = usrv::config::reference::examples("usrv");
    assert_eq!(examples.len(), 1);
    let config = write_config(dir.path(), &examples[0]);

    let output = spawn_usrv_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "station: N7LEM\ntnc: http://127.0.0.1:9100\nsessions: unix /run/usrv/sessions.sock\ntnc_emu: TNC2 on /dev/tnc0 (streams 4)\n"
    );
}

#[test]
fn the_daemon_serves_telnet_sessions_on_its_socket() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("usrv.sock");
    let config = write_config(
        dir.path(),
        &format!(
            r#"
station {{
    callsign "N7LEM"
    storage "{}"
}}
sessions {{
    address unix "{}"
}}
"#,
            dir.path().join("data").display(),
            socket.display()
        ),
    );
    let mut child = spawn_usrv(&config);
    wait_for_line(child.take_stdout(), "usrv daemon up", Duration::from_secs(10));
    assert!(socket.exists(), "the daemon serves the session interface on {}", socket.display());

    let telnet =
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let path = socket.clone();
        let channel = tonic::transport::Endpoint::from_static("http://unix.socket")
            .connect_with_connector_lazy(tower::service_fn(move |_: tonic::transport::Uri| {
                let path = path.clone();
                async move {
                    tokio::net::UnixStream::connect(path).await.map(hyper_util::rt::TokioIo::new)
                }
            }));
        let mut client = usession::sessions_client::SessionsClient::new(channel);
        let listener = client
            .listen(usession::ListenRequest {
                listen: Some(usession::listen_request::Listen::Telnet(usession::TelnetListen {
                    address: Some(usession::Socket { address: telnet.clone() }),
                    tls: None,
                    srp: false,
                    service: "telnet".to_owned(),
                })),
                backlog: None,
            })
            .await
            .unwrap()
            .into_inner()
            .listener;
        let (to_usrv, requests) = tokio::sync::mpsc::channel(4);
        to_usrv
            .send(usession::Inbound {
                message: Some(usession::inbound::Message::Take(usession::Take { listener })),
            })
            .await
            .unwrap();
        let accepting = tokio::spawn({
            let mut client = client.clone();
            async move {
                client
                    .accept(tokio_stream::wrappers::ReceiverStream::new(requests))
                    .await
                    .map(tonic::Response::into_inner)
            }
        });

        let mut caller = tokio::net::TcpStream::connect(&telnet).await.unwrap();
        let mut heard = Vec::new();
        let mut chunk = [0u8; 256];
        while !String::from_utf8_lossy(&heard).contains("user: ") {
            let n = caller.read(&mut chunk).await.unwrap();
            assert!(n > 0, "hung up before the login prompt");
            heard.extend_from_slice(&chunk[..n]);
        }
        caller.write_all(b"W1AW\r\n").await.unwrap();

        let mut circuit = tokio::time::timeout(Duration::from_secs(5), accepting)
            .await
            .expect("a circuit")
            .unwrap()
            .unwrap();
        let first = circuit.message().await.unwrap().unwrap();
        let Some(usession::from_engine::Message::Established(established)) = first.message else {
            panic!("expected Established, got {first:?}");
        };
        assert_eq!(established.protocol, usession::Protocol::Telnet as i32);
        assert_eq!(established.user, Some(usession::Station { callsign: "W1AW".into(), ssid: 0 }));
    });

    sigterm(&child);
    let output = child.wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "daemon exit status: {:?}", output.status);
}
