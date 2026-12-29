// SPDX-License-Identifier: ISC

//! Tests that run the stationd program: that it checks its
//! configuration.
//!
//! Design: [session-daemon](/docs/Archive/session-daemon.md).

use std::path::Path;
use std::time::Duration;

use stationd::sockets::Locked;
use testkit::{ChildGuard, write_file};

fn n7lem(sockets: &Path) -> String {
    format!("station {{\n    id \"N7LEM\"\n    sockets \"{}\"\n}}\n", sockets.display())
}

fn write_config(dir: &Path, contents: &str) -> std::path::PathBuf {
    write_file(dir, "station.kdl", contents)
}

fn spawn_stationd_with(flags: &[&str], config: &Path) -> ChildGuard {
    let mut args = flags.to_vec();
    args.push(config.to_str().expect("a path in UTF-8"));
    testkit::process::spawn_publishing(
        Path::new(env!("CARGO_BIN_EXE_stationd")),
        &args,
        &config.with_extension("log"),
        &[],
    )
}

#[test]
fn check_says_what_the_daemon_would_run_and_exits() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
station {
    id "N7LEM"
    sockets "/run/urf"
}
"#,
    );

    let output = spawn_stationd_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "station: N7LEM\ntnc: not attached\n");
}

#[test]
fn check_reports_the_work_factor_passwords_are_hashed_at() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        "station {\n    id \"N7LEM\"\n    sockets \"/run/urf\"\n    password_hash {\n        memory_kib 65536\n        passes 3\n        lanes 4\n    }\n}\n",
    );

    let output = spawn_stationd_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "station: N7LEM\ntnc: not attached\npassword_hash: memory_kib 65536, passes 3, lanes 4\n"
    );
}

#[test]
fn check_neither_makes_nor_locks_the_sockets_directory() {
    let dir = tempfile::tempdir().unwrap();
    let sockets = dir.path().join("sockets");
    let config = write_config(dir.path(), &n7lem(&sockets));

    let output = spawn_stationd_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert_eq!(output.status.code(), Some(0));
    assert!(!sockets.exists());

    let _serving = Locked::open(&sockets).unwrap();
    let output = spawn_stationd_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn stationd_does_not_start_while_another_serves_its_sockets_directory() {
    let dir = tempfile::tempdir().unwrap();
    let sockets = dir.path().join("sockets");
    let config = write_config(dir.path(), &n7lem(&sockets));
    let _serving = Locked::open(&sockets).unwrap();
    let userd = write_file(&sockets, "userd.sock", "the other stationd's");

    let output = spawn_stationd_with(&[], &config).wait_exit(Duration::from_secs(10));
    assert_eq!(
        (output.status.code(), String::from_utf8_lossy(&output.stderr).into_owned()),
        (
            Some(1),
            format!(
                "Error: another stationd is serving the sockets directory {}\n",
                sockets.display()
            )
        )
    );
    assert_eq!(std::fs::read_to_string(&userd).unwrap(), "the other stationd's");
    assert_eq!(std::fs::read_dir(&sockets).unwrap().count(), 2);
}

#[test]
fn check_reports_a_bad_config_and_fails() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(dir.path(), "station {\n    locater \"FN20xx\"\n}\n");

    let output = spawn_stationd_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(r#"unknown key "locater" in station (did you mean "locator"?)"#),
        "{stderr}"
    );
}

#[test]
fn the_reference_config_passes_check() {
    let dir = tempfile::tempdir().unwrap();
    let examples = urf_config::reference::examples("station");
    assert_eq!(examples.len(), 1);
    let config = write_config(dir.path(), &examples[0]);

    let output = spawn_stationd_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        [
            "station: N7LEM",
            "netrom: N7LEM-3",
            "tnc: unix:/run/packetd/sessions.sock, configured at \
             unix:/run/packetd-control/control.sock, \
             calls handed over at unix:/run/packetd/descriptors.sock",
            "tls: self-signed certificate",
            "node: answers at LEM (NET/ROM)",
            "telnet: 127.0.0.1:8010",
            "ssh: [::]:8022",
            "http: [::]:8080, [::]:8443 (tls)",
            "finger: 127.0.0.1:79",
            "bbs: answers at N7LEM-1, LEMBBS (quality 200)",
            "smtp: 127.0.0.1:2525",
            "pop3: 127.0.0.1:1110",
            "ftp: 127.0.0.1:2121 (passive 50000-50100)",
            "abtp: answers at N7LEM-3",
            "forward: VK2DOT every 10m by ABTP at VK2DOT-3 over AX.25 port vhf0",
            "forward: W1AW every 1h by FBB over NET/ROM",
            "chat: answers at N7LEM-2, LEMCHT (quality 255)",
            "relay: 127.0.0.1:8772",
            "spawn WX: /usr/local/bin/wx --raw, answers at N7LEM-4",
            "aprs: at unix:/run/aprsd/aprs.sock",
            "",
        ]
        .join("\n")
    );
}

const KZ2X: &str = "station: KZ2X\n\
                    netrom: KZ2X-3\n\
                    netrom route KA5D-7: on port inet, quality 200, inp3\n\
                    netrom route HB1BBS: on port inet, quality 200\n\
                    netrom route KY2D: on port inet, quality 200\n\
                    netrom route N3HYM: on port inet, quality 200\n\
                    netrom route KW1U: on port inet, quality 200, inp3\n\
                    rose: KZ2X at 2403110100\n\
                    rose route 2403110: via KA5D-7 on port inet\n\
                    arngll: KZ2X\n\
                    tnc: unix:/run/packetd/sessions.sock, configured at \
                    unix:/run/packetd-control/control.sock, \
             calls handed over at unix:/run/packetd/descriptors.sock\n\
                    starts modem: timberwolf --config /etc/urf/timberwolf.kdl\n\
                    starts axinetd: axinetd /etc/urf/axinetd.kdl\n\
                    starts packetd: packetd /etc/urf/packetd.kdl\n\
                    starts aprsd: aprsd /etc/urf/aprsd.kdl\n\
                    tls: self-signed certificate\n\
                    node: answers at KZNODE (NET/ROM)\n\
                    telnet: [::]:23, [::]:992 (tls)\n\
                    ssh: [::]:22\n\
                    http: 127.0.0.1:8080\n\
                    finger: [::]:79\n\
                    convers: answers at KZ2X-7, KZCONV (quality 180)\n\
                    spawn TIP: /opt/local/sbin/axpad, answers at KZ2X-1, KZPAD (quality 235)\n\
                    beacon ID: to ID as KZ2X-1 on port vhf0 every 30m\n\
                    beacon BEACON: to BEACON on port vhf0 every 1h\n\
                    aprs: at unix:/run/aprsd/aprs.sock\n\
                    ttylink: answers at KZ2X-4; KZ2X takes 2 calls over SSH on [::]:9030\n";

#[test]
fn kz2x_passes_check() {
    let dir = tempfile::tempdir().unwrap();
    let config =
        write_config(dir.path(), include_str!("../../docs/stationd/stations/kz2x/station.kdl"));

    let output = spawn_stationd_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout), KZ2X);
}

#[test]
fn check_says_what_kz2x_would_run() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_stationd"))
        .args([
            "--check",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/stationd/stations/kz2x/station.kdl"),
        ])
        .output()
        .unwrap();
    assert_eq!(
        (output.status.code(), String::from_utf8_lossy(&output.stdout).as_ref()),
        (Some(0), KZ2X),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn check_of(services: &str, tnc: &str) -> (Option<i32>, String) {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        &format!(
            "station {{\n    id \"N7LEM\"\n    sockets \"/run/urf\"\n}}\n{services}tnc {{\n    \
             control unix \"/run/packetd-control/control.sock\"\n    \
             address unix \"/run/packetd/sessions.sock\"\n{tnc}}}\n"
        ),
    );
    let output = spawn_stationd_with(&["--check"], &config).wait_exit(Duration::from_secs(10));
    (output.status.code(), String::from_utf8_lossy(&output.stderr).into_owned())
}

fn running_wx(attach: &str) -> String {
    format!(
        "services {{\n    spawn \"WX\" {{\n        command \"/usr/local/bin/wx\"\n        \
         address ax25 \"N7LEM\"\n        attach \"{attach}\"\n    }}\n}}\n"
    )
}

#[test]
fn stationd_refuses_a_tnc_without_packetds_descriptor_socket_when_a_program_answers_calls() {
    let missing = (Some(1), "Error: missing required parameter: tnc.descriptors\n".to_owned());
    for services in ["".to_owned(), running_wx("pty"), running_wx("socket"), running_wx("tty")] {
        assert_eq!(check_of(&services, ""), missing, "{services}");
        assert_eq!(
            check_of(&services, "    descriptors unix \"/run/packetd/descriptors.sock\"\n"),
            (Some(0), String::new()),
            "{services}"
        );
    }
}

#[test]
fn stationd_refuses_a_spawn_service_that_does_not_say_how_its_program_is_attached() {
    let services = "services {\n    spawn \"WX\" {\n        command \"/usr/local/bin/wx\"\n        \
                    address ax25 \"N7LEM\"\n    }\n}\n";
    assert_eq!(
        check_of(services, "    descriptors unix \"/run/packetd/descriptors.sock\"\n"),
        (
            Some(1),
            "Error: Failed to parse config: missing required parameter: \
             attach in spawn \"WX\" (\"tty\", \"pty\" or \"socket\")\n"
                .to_owned()
        )
    );
}

#[test]
fn a_station_whose_only_address_is_the_ttylink_port_needs_no_descriptor_socket() {
    let ttylink = "ttylink {\n    address ax25 \"N7LEM\"\n    operator {\n        \
                   address tcp \"127.0.0.1\" 9030\n        callsign \"N7LEM\"\n        slots 1\n    }\n}\n";
    assert_eq!(check_of(ttylink, ""), (Some(0), String::new()));
}
