// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! Two-process boot test, daemon half.
//!
//! Design: [session-daemon](/docs/design/session-daemon.md), phase 2.
//!
//! The usrv binary is the session daemon: it boots from a config
//! containing only daemon sections, and it rejects application
//! sections — those belong in noded.kdl.  The application half of
//! the boot test lives in the noded package.

use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn write_config(dir: &std::path::Path, contents: &str) -> std::path::PathBuf {
    let path = dir.join("usrv.kdl");
    std::fs::File::create(&path).unwrap().write_all(contents.as_bytes()).unwrap();
    path
}

fn spawn_usrv(config: &std::path::Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_usrv"))
        .arg(config)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn usrv")
}

fn sigterm(child: &Child) {
    let status =
        Command::new("kill").args(["-TERM", &child.id().to_string()]).status().expect("run kill");
    assert!(status.success(), "kill -TERM failed");
}

fn wait_exit(mut child: Child, timeout: Duration) -> std::process::Output {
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

/// The daemon boots from a daemon-only config, stays up, and exits
/// cleanly on SIGTERM.
#[test]
#[ignore = "phase 2: usrv becomes the daemon (usrv-h6i.3)"]
fn daemon_boots_and_shuts_down_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
identity {
    node_id "N7LEM"
}
"#,
    );

    let mut child = spawn_usrv(&config);
    std::thread::sleep(Duration::from_millis(800));
    assert!(child.try_wait().unwrap().is_none(), "daemon exited prematurely");

    sigterm(&child);
    let output = wait_exit(child, Duration::from_secs(5));
    assert!(
        output.status.success(),
        "daemon exit status: {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The daemon rejects a config carrying application sections.
#[test]
#[ignore = "phase 2: usrv becomes the daemon (usrv-h6i.3)"]
fn daemon_rejects_application_config() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
identity {
    node_id "N7LEM"
}
services {
    telnet {
        tcp "127.0.0.1" 0
    }
}
"#,
    );

    let child = spawn_usrv(&config);
    let output = wait_exit(child, Duration::from_secs(5));
    assert!(!output.status.success(), "daemon must reject application sections");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("telnet"), "error names the offending section, got: {stderr}");
}
