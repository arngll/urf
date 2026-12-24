// SPDX-License-Identifier: ISC

use std::process::{Command, Output};

fn check(config: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_packetd")).args(["--check", config]).output().unwrap()
}

#[test]
fn check_says_what_kz2x_would_run_and_exits() {
    let output =
        check(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/stationd/stations/kz2x/packetd.kdl"));
    assert_eq!(
        (output.status.code(), String::from_utf8_lossy(&output.stdout).as_ref()),
        (
            Some(0),
            "node: max-links 1024, disconnects within 30s\n\
             control: unix /run/packetd-control/control.sock\n\
             sessions: unix /run/packetd/sessions.sock\n\
             descriptors: unix /run/packetd/descriptors.sock\n\
             modem tcp: unix:/run/axinetd/tcp.sock\n\
             modem tw: unix:/run/timberwolf/modem.sock\n\
             modem udp0: unix:/run/axinetd/udp0.sock\n\
             modem udp1: unix:/run/axinetd/udp1.sock\n\
             port 1 vhf0: modem tw channel 2m, AFSK1200 HDLC\n\
             port 2 vhf1: modem tw channel aprs, AFSK1200 HDLC\n\
             port 3 ka5d: modem udp0 channel ka5d, AFSK1200 HDLC\n\
             port 4 hb1bbs: modem udp0 channel hb1bbs, AFSK1200 HDLC\n\
             port 5 ky2d: modem udp0 channel ky2d, AFSK1200 HDLC\n\
             port 6 n3hym: modem udp0 channel n3hym, AFSK1200 HDLC\n\
             port 7 udp1: modem udp1 channel loopback, AFSK1200 HDLC\n\
             port 8 kw1u: modem tcp channel kw1u, AFSK1200 HDLC\n\
             netrom\n\
             rose\n"
        ),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn check_names_what_it_refuses_and_fails() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("packetd.kdl");
    std::fs::write(&config, "node {\n    callsign \"KZ2X\"\n}\n").unwrap();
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
            "Error: configuration does not match the schema:\n  \
             line 2: unknown key \"callsign\" in node\n"
        )
    );
}

#[test]
fn check_names_every_key_its_schema_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("packetd.kdl");
    std::fs::write(
        &config,
        "node {\n    telemtry #true\n}\n\
         sessions {\n    address unix \"/run/packetd/sessions.sock\"\n}\n\
         control {\n    address unix \"/run/packetd-control/control.sock\"\n}\n\
         modem \"tw\" {\n    address unix \"/run/timberwolf/modem.sock\"\n}\n\
         port \"vhf0\" {\n    modem \"tw\"\n    channel \"2m\"\n    modulation \"AFSK1200\"\n    \
         framing \"HDLC\"\n    quality 200\n}\n",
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
            "Error: configuration does not match the schema:\n  \
             line 2: unknown key \"telemtry\" in node (did you mean \"telemetry\"?)\n  \
             line 18: unknown key \"quality\" in port\n"
        )
    );
}
