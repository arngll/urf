// SPDX-License-Identifier: ISC

use std::process::{Command, Output};

fn check(text: &str) -> (Output, std::path::PathBuf, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("kissemud.kdl");
    std::fs::write(&config, text).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_kissemud"))
        .args(["--check", config.to_str().unwrap()])
        .output()
        .unwrap();
    (output, config, dir)
}

#[test]
fn check_says_what_the_daemon_would_run_and_exits() {
    let (output, _, _dir) = check(
        "daemon {\n    address unix \"/run/packetd/sessions.sock\"\n}\n\
         tnc_emu_port {\n    id \"N7LEM-7\"\n    pty_path \"/run/kissemud/tnc0\"\n    port \"vhf\"\n    \
         streams 4\n}\n\
         tnc_emu_port {\n    id \"N7LEM-8\"\n    pty_path \"/run/kissemud/tnc1\"\n    port \"hf\"\n    \
         mode \"wa8ded\"\n}\n\
         tnc_emu_port {\n    id \"N7LEM-9\"\n    pty_path \"/run/kissemud/tnc2\"\n    port \"uhf\"\n    \
         enabled #false\n}\n",
    );
    assert_eq!(
        (output.status.code(), String::from_utf8_lossy(&output.stdout).as_ref()),
        (
            Some(0),
            "daemon: unix:/run/packetd/sessions.sock\n\
             tnc /run/kissemud/tnc0: N7LEM-7 on vhf, tnc2, streams 4\n\
             tnc /run/kissemud/tnc1: N7LEM-8 on hf, wa8ded, streams 1\n\
             tnc /run/kissemud/tnc2: disabled\n"
        ),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn check_names_what_it_refuses_and_fails() {
    let (output, config, _dir) = check(
        "daemon {\n    address unix \"/run/packetd/sessions.sock\"\n}\n\
         tnc_emu_port {\n    id \"N7LEM-7\"\n    port \"vhf\"\n}\n",
    );
    assert_eq!(
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).as_ref(),
            String::from_utf8_lossy(&output.stderr).as_ref()
        ),
        (
            Some(1),
            "",
            format!(
                "Error: parsing {}\n\nCaused by:\n    missing tnc_emu_port pty_path\n",
                config.display()
            )
            .as_str()
        )
    );
}

#[test]
fn check_names_every_key_its_schema_refuses() {
    let (output, config, _dir) = check(
        "daemon {\n    address unix \"/run/packetd/sessions.sock\"\n}\n\
         tnc_emu_port {\n    id \"N7LEM-7\"\n    pty_path \"/run/kissemud/tnc0\"\n    port \"vhf\"\n    \
         stream 4\n}\n\
         tnc_emu_port {\n    id \"N7LEM-8\"\n    pty_path \"/run/kissemud/tnc1\"\n    port \"hf\"\n    \
         mode \"wa8ded\" \"tnc2\"\n}\n",
    );
    assert_eq!(
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).as_ref(),
            String::from_utf8_lossy(&output.stderr).as_ref()
        ),
        (
            Some(1),
            "",
            format!(
                "Error: parsing {}\n\nCaused by:\n    \
                 configuration does not match the schema:\n      \
                 line 8: unknown key \"stream\" in tnc_emu_port (did you mean \"streams\"?)\n      \
                 line 14: \"mode\" in tnc_emu_port takes 1 value, got 2\n",
                config.display()
            )
            .as_str()
        )
    );
}
