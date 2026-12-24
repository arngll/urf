// SPDX-License-Identifier: ISC

//! Tests that run the stationd program: that it boots, shuts down, and
//! checks its configuration.
//!
//! Design: [session-daemon](/docs/Archive/session-daemon.md).

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use testkit::{ChildGuard, write_file};

mod support;

fn write_config(dir: &Path, contents: &str) -> std::path::PathBuf {
    write_file(dir, "station.kdl", contents)
}

fn spawn_stationd(config: &Path) -> ChildGuard {
    support::spawn_stationd(config, &[], &[])
}

fn spawn_stationd_with(flags: &[&str], config: &Path) -> ChildGuard {
    support::spawn_stationd(config, flags, &[])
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

    let mut child = spawn_stationd(&config);
    child.says("stationd daemon up", Duration::from_secs(10));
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
    let config = dir.path().join("station.kdl");
    rustix::fs::mkfifoat(rustix::fs::CWD, &config, rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR)
        .unwrap();

    let child = spawn_stationd(&config);
    let fifo = testkit::wait::tried(Duration::from_secs(10), || {
        rustix::fs::open(
            &config,
            rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::NONBLOCK,
            rustix::fs::Mode::empty(),
        )
    })
    .expect("stationd opens its config");

    child.sigterm();
    let _ = std::fs::File::from(fifo)
        .write_all(b"station {\n    id \"N7LEM\"\n    storage \":memory:\"\n}\n");
    let output = child.wait_exit(Duration::from_secs(10));
    let stdout = testkit::process::plain(&String::from_utf8_lossy(&output.stdout));
    let said: Vec<&str> = stdout
        .lines()
        .filter_map(|line| line.split_once(" log: ")?.1.split_once(" log.target=\"stationd\""))
        .map(|(message, _)| message)
        .collect();
    assert_eq!(
        (output.status.code(), &said[said.len().saturating_sub(2)..]),
        (Some(0), &["Shutdown signal received", "Shutdown complete."][..]),
        "status: {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The daemon attaches to the packetd that the operator names.  A packetd
/// that is not there yet does not stop the daemon booting or shutting
/// down cleanly.
#[test]
fn daemon_attaches_to_a_packetd_that_is_not_answering() {
    let dir = tempfile::tempdir().unwrap();
    let packetd = dir.path().join("packetd.sock");
    let config = write_config(
        dir.path(),
        &format!(
            r#"
station {{
    id "N7LEM"
}}
tnc {{
    control unix "{}"
    address unix "{}"
    descriptors unix "{}"
}}
"#,
            dir.path().join("control.sock").display(),
            packetd.display(),
            dir.path().join("descriptors.sock").display()
        ),
    );

    let mut child = spawn_stationd(&config);
    child.says(
        &format!("stationd daemon up: N7LEM — packetd at unix:{}", packetd.display()),
        Duration::from_secs(10),
    );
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

fn executable(dir: &Path, name: &str) -> String {
    let path =
        write_file(dir, name, "#!/bin/sh\ntrap 'exit 0' TERM\nwhile :; do sleep 0.1; done\n");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.display().to_string()
}

fn supervised(said: &str, what: &str) -> Vec<String> {
    testkit::process::plain(said)
        .lines()
        .filter_map(|line| line.split_once(" log: ")?.1.split_once(" log.target="))
        .filter(|(_, target)| target.starts_with("\"stationd::supervisor\""))
        .filter_map(|(message, _)| Some(message.split_once(what)?.0.to_owned()))
        .collect()
}

#[test]
fn stationd_starts_what_its_config_names_in_order_and_stops_it_in_reverse() {
    let dir = tempfile::tempdir().unwrap();
    let [modem, axinetd, packetd, aprsd] =
        ["modem", "axinetd", "packetd", "aprsd"].map(|name| executable(dir.path(), name));
    let config = write_config(
        dir.path(),
        &format!(
            r#"
station {{
    id "N7LEM"
    storage "{dir}/data"
}}
tnc {{
    control unix "{dir}/control.sock"
    address unix "{dir}/sessions.sock"
    descriptors unix "{dir}/descriptors.sock"
}}
programs {{
    modem "{modem}"
    axinetd "{axinetd}"
    packetd "{packetd}"
    aprsd "{aprsd}"
}}
"#,
            dir = dir.path().display(),
        ),
    );

    let mut child = spawn_stationd(&config);
    child.comes_up("stationd daemon up");
    child.sigterm();
    let output = child.wait_exit(Duration::from_secs(30));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let said = String::from_utf8_lossy(&output.stdout);
    let started = [
        format!("modem ({modem})"),
        format!("axinetd ({axinetd})"),
        format!("packetd ({packetd})"),
    ];
    let pids = supervised(&said, ": pid ");
    assert_eq!(pids[..3], started, "{said}");
    let services: Vec<_> =
        pids[3..].iter().filter_map(|pid| Some(pid.split_once(" (")?.0)).collect();
    assert_eq!(services, ["userd", "messagesd"], "{said}");
    assert_eq!(
        supervised(&said, " stopped: "),
        ["messagesd", "userd", "packetd", "axinetd", "modem"],
        "{said}"
    );
}

#[test]
fn stationd_stops_at_once_when_signaled_while_it_waits_for_its_packetd() {
    let dir = tempfile::tempdir().unwrap();
    let packetd = executable(dir.path(), "packetd");
    let config = write_config(
        dir.path(),
        &format!(
            r#"
station {{
    id "N7LEM"
    storage "{dir}/data"
}}
tnc {{
    control unix "{dir}/control.sock"
    address unix "{dir}/sessions.sock"
    descriptors unix "{dir}/descriptors.sock"
}}
programs {{
    packetd "{packetd}"
}}
"#,
            dir = dir.path().display(),
        ),
    );

    let child = spawn_stationd(&config);
    child.says(&format!("packetd ({packetd}): pid "), Duration::from_secs(10));
    let signaled = std::time::Instant::now();
    child.sigterm();
    let output = child.wait_exit(Duration::from_secs(30));
    let took = signaled.elapsed();
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert!(took < Duration::from_secs(4), "it took {took:?}:\n{said}");
    assert!(!said.contains("stationd daemon up"), "{said}");
    assert_eq!(supervised(&said, " stopped: "), ["packetd"], "{said}");
}

#[test]
fn a_program_named_without_a_directory_is_looked_for_beside_stationd() {
    let dir = tempfile::tempdir().unwrap();
    let station = in_memory("");
    let config =
        write_config(dir.path(), &format!("{station}programs {{\n    modem \"nonesuch\"\n}}\n"));
    let child = spawn_stationd(&config);
    let beside = Path::new(env!("CARGO_BIN_EXE_stationd")).with_file_name("nonesuch");
    child.says(&format!("modem: cannot run {}: ", beside.display()), Duration::from_secs(10));
    exited_cleanly(child);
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
"#,
    );

    let output = spawn_stationd_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "station: N7LEM\ntnc: not attached\n");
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
    let examples = urf::config::reference::examples("station");
    assert_eq!(examples.len(), 1);
    let config = write_config(dir.path(), &examples[0]);

    let output = spawn_stationd_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        [
            "station: N7LEM",
            "netrom: N7LEM-3 alias LEM",
            "tnc: unix:/run/packetd/sessions.sock, configured at \
             unix:/run/packetd-control/control.sock, \
             calls handed over at unix:/run/packetd/descriptors.sock",
            "tls: self-signed certificate",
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
                    netrom: KZ2X-3 alias KZNODE\n\
                    tnc: unix:/run/packetd/sessions.sock, configured at \
                    unix:/run/packetd-control/control.sock, \
             calls handed over at unix:/run/packetd/descriptors.sock\n\
                    starts modem: timberwolf --config /etc/urf/timberwolf.kdl\n\
                    starts axinetd: axinetd --listen /run/axinetd/udp0.sock --bind 0.0.0.0:10093 --peer ka5d=192.0.2.1:10093 --peer hb1bbs=192.0.2.3:10093 --peer ky2d=192.0.2.4:10093 --peer n3hym=192.0.2.5:10093\n\
                    starts axinetd: axinetd --listen /run/axinetd/udp1.sock --bind 127.0.0.1:10094 --peer loopback=127.0.0.1:10094\n\
                    starts axinetd: axinetd --listen /run/axinetd/tcp.sock --tcp-connect kw1u=192.0.2.2:10093\n\
                    starts packetd: packetd /etc/urf/packetd.kdl\n\
                    starts aprsd: aprsd /etc/urf/aprsd.kdl\n\
                    tls: self-signed certificate\n\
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

fn in_memory(services: &str) -> String {
    format!(
        "station {{\n    id \"N7LEM\"\n    storage \":memory:\"\n}}\nservices {{\n{services}}}\n"
    )
}

fn exited_cleanly(child: ChildGuard) {
    child.sigterm();
    let output = child.wait_exit(Duration::from_secs(10));
    assert!(
        output.status.success(),
        "stationd exit status: {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn stationd_serves_smtp_and_shuts_down_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        &in_memory(
            "    bbs {\n        smtp {\n            address tcp \"127.0.0.1\" 0\n        }\n    }\n",
        ),
    );
    let mut child = spawn_stationd(&config);
    let smtp_port = child.bound("smtp", Duration::from_secs(10)).port();
    let mut smtp = testkit::wait::connect(smtp_port, Duration::from_secs(5));
    smtp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut greeting = [0; 64];
    let n = smtp.read(&mut greeting).unwrap();
    assert_eq!(&greeting[..n], b"220 N7LEM ubb SMTP Service Ready\r\n");
    exited_cleanly(child);
}

#[test]
fn stationd_does_not_start_over_a_port_file_that_is_already_there() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(dir.path(), &in_memory(""));
    let ports = write_file(dir.path(), "another.ports", "another's");
    let output = testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_stationd")),
        &["--port-file", ports.to_str().unwrap(), config.to_str().unwrap()],
        &dir.path().join("stationd.log"),
        &[],
    )
    .wait_exit(Duration::from_secs(10));
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(std::fs::read_to_string(&ports).unwrap(), "another's");
}

fn heard_until(stream: &mut std::net::TcpStream, needle: &str) {
    let mut heard = Vec::new();
    let mut buf = [0u8; 256];
    while !String::from_utf8_lossy(&heard).contains(needle) {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => {
                panic!("never heard {needle:?}; heard {:?}", String::from_utf8_lossy(&heard))
            }
            Ok(n) => heard.extend_from_slice(&buf[..n]),
        }
    }
}

#[test]
fn stationd_exits_on_sigterm_with_a_relay_session_holding_half_a_body() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        &in_memory("    relay {\n        address tcp \"127.0.0.1\" 0\n    }\n    bbs {\n    }\n"),
    );
    let mut child = spawn_stationd(&config);
    let relay_port = child.bound("relay", Duration::from_secs(10)).port();

    let mut relay = testkit::wait::connect(relay_port, Duration::from_secs(10));
    relay.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    relay.write_all(b"VK2DOT\r\nsecret\r\n").unwrap();
    heard_until(&mut relay, ">\r\n");
    relay.write_all(b"[FBB-7.0.10-FHB$]\r\nFB P VK2DOT NOAM N7LEM BID456 4 0\rF> 21\r").unwrap();
    heard_until(&mut relay, "FS +\r");
    relay.write_all(&[0x01, 0x10, b'F', b'i', b'f', b't', b'h', 0x00]).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    exited_cleanly(child);
}

#[test]
fn stationd_stops_gracefully_when_signaled_while_it_reads_a_certificate() {
    let dir = tempfile::tempdir().unwrap();
    let cert = dir.path().join("cert.pem");
    rustix::fs::mkfifoat(rustix::fs::CWD, &cert, rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR)
        .unwrap();
    let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let key = write_file(dir.path(), "key.pem", &certified.signing_key.serialize_pem());
    let config = write_config(
        dir.path(),
        &in_memory(&format!(
            "    bbs {{\n        smtp {{\n            address tcp \"127.0.0.1\" 0 {{\n                tls {{\n                    cert \"{}\"\n                    key \"{}\"\n                }}\n            }}\n        }}\n    }}\n",
            cert.display(),
            key.display()
        )),
    );

    let child = spawn_stationd(&config);
    let fifo = testkit::wait::tried(Duration::from_secs(10), || {
        rustix::fs::open(
            &cert,
            rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::NONBLOCK,
            rustix::fs::Mode::empty(),
        )
    })
    .expect("stationd opens the SMTP certificate");

    child.sigterm();
    let _ = std::fs::File::from(fifo).write_all(certified.cert.pem().as_bytes());
    let output = child.wait_exit(Duration::from_secs(10));
    let stdout = testkit::process::plain(&String::from_utf8_lossy(&output.stdout));
    let said: Vec<&str> = stdout
        .lines()
        .filter_map(|line| line.split_once(" log: ")?.1.split_once(" log.target=\"stationd\""))
        .map(|(message, _)| message)
        .collect();
    assert_eq!(
        (output.status.code(), &said[said.len().saturating_sub(2)..]),
        (Some(0), &["Shutdown signal received", "Shutdown complete."][..]),
        "status: {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn stationd_refuses_two_services_at_one_callsign() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
station {
    id "N7LEM"
    storage ":memory:"
}
services {
    bbs {
        address ax25 "N7LEM-1"
    }
    chat {
        address ax25 "N7LEM-1"
    }
}
"#,
    );
    let output = spawn_stationd(&config).wait_exit(Duration::from_secs(5));
    assert!(!output.status.success(), "stationd must refuse a callsign two services claim");
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "Error: the BBS and chat are both configured at N7LEM-1\n"
    );
}

#[test]
fn stationd_refuses_a_tnc_without_packetds_control_socket() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        "station {\n    id \"N7LEM\"\n}\ntnc {\n    address unix \"/run/packetd/sessions.sock\"\n}\n",
    );
    for args in [&["--check"][..], &[]] {
        let output = spawn_stationd_with(args, &config).wait_exit(Duration::from_secs(10));
        assert!(!output.status.success(), "stationd must refuse to run without packetd's control");
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            "Error: missing required parameter: tnc.control\n"
        );
    }
}

fn check_of(services: &str, tnc: &str) -> (Option<i32>, String) {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        &format!(
            "station {{\n    id \"N7LEM\"\n}}\n{services}tnc {{\n    \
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

#[test]
fn stationd_refuses_a_packetd_address_that_is_not_an_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        "station {\n    id \"N7LEM\"\n}\ntnc {\n    control unix \"/run/packetd-control/control.sock\"\n    descriptors unix \"/run/packetd/descriptors.sock\"\n    address url \"not an endpoint\"\n}\n",
    );
    let output = spawn_stationd(&config).wait_exit(Duration::from_secs(10));
    assert!(!output.status.success(), "stationd must refuse an unusable packetd address");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("tnc.address: 'not an endpoint' (invalid uri character)"),
        "the error names what the operator wrote: {stderr}"
    );
}
