// SPDX-License-Identifier: ISC

use std::process::{Command, Output};

fn check(config: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_timberwolf")).args(["--check", config]).output().unwrap()
}

fn refusal(args: &[&str]) -> (Option<i32>, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_timberwolf")).args(args).output().unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    (output.status.code(), stderr.lines().next().unwrap_or_default().to_owned())
}

#[test]
fn the_configuration_file_is_not_given_with_a_flag() {
    assert_eq!(
        refusal(&["--config", "timberwolf.kdl"]),
        (Some(2), "error: unexpected argument '--config' found".to_owned())
    );
}

#[test]
fn the_configuration_file_has_no_default() {
    assert_eq!(
        refusal(&["--check"]),
        (Some(2), "error: the following required arguments were not provided:".to_owned())
    );
}

#[test]
fn check_says_what_kz2x_would_run_without_opening_a_device() {
    let output = check(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../docs/stationd/stations/kz2x/timberwolf.kdl"
    ));
    assert_eq!(
        (output.status.code(), String::from_utf8_lossy(&output.stdout).as_ref()),
        (
            Some(0),
            "listen: unix /run/timberwolf/modem.sock\n\
             channel 2m: device hw:CARD=Device,DEV=0 at 48000 Hz; afsk1200; framing hdlc fx25 il2p; \
             ptt serial-rts /dev/serial/by-id/usb-Silicon_Labs_CP2102N_USB_to_UART_Bridge_Controller_2m-if00-port0\n\
             channel aprs: device hw:CARD=Device_1,DEV=0 at 48000 Hz; afsk1200; framing hdlc; \
             ptt serial-rts /dev/serial/by-id/usb-Silicon_Labs_CP2102N_USB_to_UART_Bridge_Controller_aprs-if00-port0\n"
        ),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn check_says_what_a_psk_channel_would_run() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("timberwolf.kdl");
    std::fs::write(
        &config,
        "server {\n    listen {\n        unix \"/run/timberwolf/modem.sock\"\n    }\n}\n\
         channel \"uhf\" {\n    device \"default\"\n    sample-rate 48000\n    modulation {\n        \
         g3ruh9600\n        oqpsk {\n            symbol-rate 1600\n            fec \"viterbi-k7\"\n        \
         }\n    }\n    ptt {\n        gpio \"/dev/gpiochip0\" 17\n    }\n    framing \"hdlc\" \"il2pc\"\n}\n",
    )
    .unwrap();
    let output = check(config.to_str().unwrap());
    assert_eq!(
        (output.status.code(), String::from_utf8_lossy(&output.stdout).as_ref()),
        (
            Some(0),
            "listen: unix /run/timberwolf/modem.sock\n\
             channel uhf: device default at 48000 Hz; g3ruh9600; oqpsk 1600 baud fec viterbi-k7 baseband direct; \
             framing hdlc il2pc; ptt gpio /dev/gpiochip0 17\n"
        ),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn check_names_what_it_refuses_and_fails() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("timberwolf.kdl");
    std::fs::write(
        &config,
        "server {\n    listen {\n        unix \"/run/timberwolf/modem.sock\"\n    }\n}\n\
         channel \"2m\" {\n    sample-rate 48000\n}\n",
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
                "Error: parsing config file: {}\n\nCaused by:\n    0: channel '2m'\n    1: missing 'device'\n",
                config.display()
            )
            .as_str()
        )
    );
}

#[test]
fn check_names_every_key_its_schema_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("timberwolf.kdl");
    std::fs::write(
        &config,
        "server {\n    listen {\n        unix \"/run/timberwolf/modem.sock\"\n    }\n}\n\
         channel \"2m\" {\n    device \"default\"\n    sample-rate 48000\n    modulation {\n        \
         afsk1200\n    }\n    tx-dealy \"120ms\"\n    framing \"hdlc\"\n}\n\
         channel \"aprs\" {\n    device \"hw:1,0\"\n    sample-rate 48000\n    modulation {\n        \
         afsk1200 {\n            path agc=#true windw=1.5\n        }\n    }\n    framing \"hdlc\"\n}\n",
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
                "Error: parsing config file: {}\n\nCaused by:\n    \
                 configuration does not match the schema:\n      \
                 line 12: unknown key \"tx-dealy\" in channel (did you mean \"tx-delay\"?)\n      \
                 line 20: unknown property \"windw\" on \"path\" in channel > modulation > afsk1200 \
                 (did you mean \"window\"?)\n",
                config.display()
            )
            .as_str()
        )
    );
}
