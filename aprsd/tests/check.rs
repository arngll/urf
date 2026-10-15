// SPDX-License-Identifier: ISC

use std::process::{Command, Output};

fn check(config: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_aprsd")).args(["--check", config]).output().unwrap()
}

#[test]
fn check_says_what_kz2x_would_run_and_exits() {
    let output =
        check(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/sessiond/stations/kz2x/aprsd.kdl"));
    assert_eq!(
        (output.status.code(), String::from_utf8_lossy(&output.stdout).as_ref()),
        (
            Some(0),
            "engine: unix:/run/packetd/sessions.sock\n\
             serve: tcp 127.0.0.1:60053\n\
             aprs: KZ2X-5 on vhf1\n\
             beacon: every 10m\n\
             igate: noam.aprs2.net:14580, receive only\n"
        ),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn check_names_what_it_refuses_and_fails() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("aprsd.kdl");
    std::fs::write(&config, "daemon {\n    address unix \"/run/packetd/sessions.sock\"\n}\n")
        .unwrap();
    let output = check(config.to_str().unwrap());
    assert_eq!(
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).as_ref(),
            String::from_utf8_lossy(&output.stderr).as_ref()
        ),
        (
            Some(1),
            "",
            format!("Error: parsing {}\n\nCaused by:\n    missing serve\n", config.display())
                .as_str()
        )
    );
}
