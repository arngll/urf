// SPDX-License-Identifier: ISC

use std::process::{Command, Output};

fn check(config: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_aprsd")).args(["--check", config]).output().unwrap()
}

#[test]
fn check_says_what_kz2x_would_run_and_exits() {
    let output =
        check(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/stationd/stations/kz2x/aprsd.kdl"));
    assert_eq!(
        (output.status.code(), String::from_utf8_lossy(&output.stdout).as_ref()),
        (
            Some(0),
            "packetd: unix:/run/packetd/sessions.sock\n\
             serve: unix /run/aprsd/aprs.sock\n\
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

#[test]
fn check_names_every_key_its_schema_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("aprsd.kdl");
    std::fs::write(
        &config,
        "daemon {\n    address unix \"/run/packetd/sessions.sock\"\n}\n\
         serve {\n    address unix \"/run/aprsd/aprs.sock\"\n}\n\
         aprs {\n    id \"KZ2X-5\"\n    port \"vhf1\"\n    beacon {\n        interval \"10m\"\n        \
         simbol \"/\" \"#\"\n    }\n}\n",
    )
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
            format!(
                "Error: parsing {}\n\nCaused by:\n    \
                 configuration does not match the schema:\n      \
                 line 9: unknown key \"port\" in aprs (did you mean \"ports\"?)\n      \
                 line 12: unknown key \"simbol\" in aprs > beacon (did you mean \"symbol\"?)\n",
                config.display()
            )
            .as_str()
        )
    );
}

#[test]
fn check_says_that_ubbnode_is_served_at_a_unix_socket() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("aprsd.kdl");
    std::fs::write(
        &config,
        "daemon {\n    address unix \"/run/packetd/sessions.sock\"\n}\n\
         serve {\n    address unix \"/run/aprsd/aprs.sock\"\n}\n\
         aprs {\n    id \"KZ2X-5\"\n}\n",
    )
    .unwrap();
    let output = check(config.to_str().unwrap());
    assert_eq!(
        (output.status.code(), String::from_utf8_lossy(&output.stdout).as_ref()),
        (
            Some(0),
            "packetd: unix:/run/packetd/sessions.sock\n\
             serve: unix /run/aprsd/aprs.sock\n\
             aprs: KZ2X-5 on every port packetd offers\n"
        ),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
