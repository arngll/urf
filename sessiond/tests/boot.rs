// SPDX-License-Identifier: ISC

//! Two-process boot test, daemon half.
//!
//! Design: [session-daemon](/docs/sessiond/design/session-daemon.md).
//!
//! The sessiond binary is the session daemon: it boots from a config
//! containing only daemon sections, and it rejects application
//! sections — those belong in ubbnode.kdl.  The application half of
//! the boot test lives in the ubbnode package.

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use testkit::{ChildGuard, write_file};

fn write_config(dir: &Path, contents: &str) -> std::path::PathBuf {
    write_file(dir, "sessiond.kdl", contents)
}

fn spawn_sessiond(config: &Path) -> ChildGuard {
    spawn_sessiond_with(&[], config)
}

fn spawn_sessiond_with(flags: &[&str], config: &Path) -> ChildGuard {
    let mut args: Vec<&str> = flags.to_vec();
    let path = config.to_str().expect("a path in UTF-8");
    args.push(path);
    testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_sessiond")),
        &args,
        &config.with_file_name("sessiond.log"),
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

    let mut child = spawn_sessiond(&config);
    child.says("sessiond daemon up", Duration::from_secs(10));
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
    let config = dir.path().join("sessiond.kdl");
    rustix::fs::mkfifoat(rustix::fs::CWD, &config, rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR)
        .unwrap();

    let child = spawn_sessiond(&config);
    let fifo = testkit::wait::tried(Duration::from_secs(10), || {
        rustix::fs::open(
            &config,
            rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::NONBLOCK,
            rustix::fs::Mode::empty(),
        )
    })
    .expect("sessiond opens its config");

    child.sigterm();
    let _ = std::fs::File::from(fifo).write_all(
        format!(
            "station {{\n    id \"N7LEM\"\n    storage \":memory:\"\n}}\nsessions {{\n    address unix \"{}\"\n}}\n",
            dir.path().join("sessiond.sock").display()
        )
        .as_bytes(),
    );
    let output = child.wait_exit(Duration::from_secs(10));
    let stdout = testkit::process::plain(&String::from_utf8_lossy(&output.stdout));
    let said: Vec<&str> = stdout
        .lines()
        .filter_map(|line| line.split_once(" log: ")?.1.split_once(" log.target=\"sessiond\""))
        .map(|(message, _)| message)
        .collect();
    assert_eq!(
        (output.status.code(), &said[said.len().saturating_sub(3)..]),
        (
            Some(0),
            &[
                "sessiond daemon up: N7LEM — protocol engine not attached",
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

    let mut child = spawn_sessiond(&config);
    child.says("sessiond daemon up: N7LEM — engine at http://127.0.0.1:", Duration::from_secs(10));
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

/// The daemon rejects a config with application sections, naming
/// them.
#[test]
fn daemon_rejects_application_config() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
station {
    id "N7LEM"
}
services {
    telnet {
        address tcp "127.0.0.1" 0
    }
}
"#,
    );

    let child = spawn_sessiond(&config);
    let output = child.wait_exit(Duration::from_secs(5));
    assert!(!output.status.success(), "daemon must reject application sections");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("telnet in services belongs in ubbnode's config (ubbnode.kdl)"),
        "error names the offending section, got: {stderr}"
    );
}

#[test]
fn daemon_rejects_spawn_config() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
station {
    id "N7LEM"
}
services {
    spawn "ECHO" {
        command "/bin/true"
    }
}
"#,
    );

    let child = spawn_sessiond(&config);
    let output = child.wait_exit(Duration::from_secs(5));
    assert!(!output.status.success(), "daemon must reject spawn services");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("spawn in services belongs in ubbnode's config (ubbnode.kdl)"),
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
    id "N7LEM"
}
sessions {
    address unix "/tmp/unused-sessions"
}
"#,
    );

    let output = spawn_sessiond_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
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

    let output = spawn_sessiond_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(r#"unknown key "locater" in station (did you mean "locator"?)"#),
        "{stderr}"
    );

    let config =
        write_config(dir.path(), "station {\n    id \"N7LEM\"\n}\nservices {\n    bbs { }\n}\n");
    let output = spawn_sessiond_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("line 5: bbs in services belongs in ubbnode's config (ubbnode.kdl)"),
        "{stderr}"
    );
}

#[test]
fn the_reference_config_passes_check() {
    let dir = tempfile::tempdir().unwrap();
    let examples = urf::config::reference::examples("sessiond");
    assert_eq!(examples.len(), 1);
    let config = write_config(dir.path(), &examples[0]);

    let output = spawn_sessiond_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "station: N7LEM\ntnc: http://127.0.0.1:9100\nsessions: unix /run/sessiond/sessions.sock\n"
    );
}

#[test]
fn the_daemon_serves_telnet_sessions_on_its_socket() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("sessiond.sock");
    let config = write_config(
        dir.path(),
        &format!(
            r#"
station {{
    id "N7LEM"
    storage ":memory:"
}}
sessions {{
    address unix "{}"
}}
"#,
            socket.display()
        ),
    );
    let child = spawn_sessiond(&config);
    child.says("sessiond daemon up", Duration::from_secs(10));
    assert!(socket.exists(), "the daemon serves the session interface on {}", socket.display());

    let telnet =
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let channel = urf::engine::dial(&urf::config::tnc::Address::Unix(socket.clone()));
        let mut client = packet_api::packet_client::PacketClient::new(channel);
        let listener = client
            .listen(packet_api::ListenRequest {
                listen: Some(packet_api::listen_request::Listen::Telnet(
                    packet_api::TelnetListen {
                        address: Some(packet_api::Socket { address: telnet.clone() }),
                        tls: None,
                        srp: false,
                        service: "telnet".to_owned(),
                    },
                )),
                backlog: None,
            })
            .await
            .unwrap()
            .into_inner()
            .listener;
        let (to_sessiond, requests) = tokio::sync::mpsc::channel(4);
        to_sessiond
            .send(packet_api::Inbound {
                message: Some(packet_api::inbound::Message::Take(packet_api::Take {
                    listener,
                    paclen: None,
                    report_outstanding: false,
                })),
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
        let Some(packet_api::from_engine::Message::Established(established)) = first.message else {
            panic!("expected Established, got {first:?}");
        };
        assert_eq!(established.protocol, packet_api::Protocol::Telnet as i32);
        assert_eq!(
            established.user,
            Some(packet_api::Station { callsign: "W1AW".into(), ssid: 0 })
        );
    });

    child.sigterm();
    let output = child.wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "daemon exit status: {:?}", output.status);
}

#[test]
fn kz2x_passes_check() {
    let dir = tempfile::tempdir().unwrap();
    let config =
        write_config(dir.path(), include_str!("../../docs/sessiond/stations/kz2x/sessiond.kdl"));

    let output = spawn_sessiond_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "station: KZ2X\ntnc: unix:/run/packetd/sessions.sock\nsessions: unix /run/sessiond/sessions.sock\n"
    );
}

#[test]
fn check_says_what_kz2x_would_run() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_sessiond"))
        .args([
            "--check",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/sessiond/stations/kz2x/sessiond.kdl"),
        ])
        .output()
        .unwrap();
    assert_eq!(
        (output.status.code(), String::from_utf8_lossy(&output.stdout).as_ref()),
        (
            Some(0),
            "station: KZ2X\ntnc: unix:/run/packetd/sessions.sock\nsessions: unix /run/sessiond/sessions.sock\n"
        ),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
