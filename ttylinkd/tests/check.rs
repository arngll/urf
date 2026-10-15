// SPDX-License-Identifier: ISC

use std::process::{Command, Output};

fn check(text: &str) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("ttylinkd.kdl");
    std::fs::write(&config, text).unwrap();
    Command::new(env!("CARGO_BIN_EXE_ttylinkd"))
        .args(["--check", config.to_str().unwrap()])
        .output()
        .unwrap()
}

#[test]
fn check_says_what_the_daemon_would_run_and_exits() {
    let output = check(
        "daemon {\n    address unix \"/run/packetd/sessions.sock\"\n}\n\
         talk {\n    address ax25 \"KZ2X-4\"\n    address netrom \"KZTALK\" quality=180\n    \
         at_once 2\n    operator {\n        address tcp \"127.0.0.1\" 7300\n        \
         callsign \"KZ2X\"\n        callsign \"N7LEM\"\n        \
         identity \"/var/lib/ttylinkd/identity.db\"\n    }\n}\n",
    );
    assert_eq!(
        (output.status.code(), String::from_utf8_lossy(&output.stdout).as_ref()),
        (
            Some(0),
            "daemon: unix:/run/packetd/sessions.sock\n\
             talk: KZ2X-4, KZTALK (quality 180), 2 at once\n\
             operator: tcp 127.0.0.1:7300 for KZ2X, N7LEM\n"
        ),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn check_names_what_it_refuses_and_fails() {
    let output = check(
        "daemon {\n    address unix \"/run/packetd/sessions.sock\"\n}\n\
         talk {\n    at_once 1\n    operator {\n        address tcp \"127.0.0.1\" 7300\n        \
         callsign \"KZ2X\"\n        identity \"/var/lib/ttylinkd/identity.db\"\n    }\n}\n",
    );
    assert_eq!(
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).as_ref(),
            String::from_utf8_lossy(&output.stderr).as_ref()
        ),
        (Some(1), "", "Error: missing required parameter: talk.address\n")
    );
}
