// SPDX-License-Identifier: ISC

//! Two-process boot test, application half.
//!
//! Design: [session-daemon](/docs/stationd/design/session-daemon.md).
//!
//! ubbnode boots from its own config file, serves HTTP and SMTP, and
//! exits cleanly on SIGTERM; it rejects daemon sections.  The daemon
//! half of the boot test lives in the stationd package.

use std::io::{Read, Write};
use std::time::Duration;

mod support;
use support::*;
#[test]
fn ubbnode_refuses_telnet_without_a_daemon_to_serve_it() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
station {
    id "N7LEM"
}
services {
    telnet {
        address tcp "127.0.0.1" 8010
    }
}
"#,
    );
    let output = spawn_ubbnode(&config).wait_exit(Duration::from_secs(5));
    assert!(!output.status.success(), "ubbnode must refuse telnet it cannot serve");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(
            "configures telnet, SSH or a spawn port on TCP, which stationd serves; name stationd in a daemon section"
        ),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// ubbnode rejects a config with daemon sections.
#[test]
fn ubbnode_rejects_daemon_config() {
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

    let child = spawn_ubbnode(&config);
    let output = child.wait_exit(Duration::from_secs(5));
    assert!(!output.status.success(), "ubbnode must reject daemon sections");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr,
        "Error: Failed to parse config: configuration has sections another binary reads:\n  line 5: sessions at the top level belongs in the stationd daemon's config (stationd.kdl)\n"
    );
}

/// ubbnode accepts a spawn service: a caller reaching its callsign
/// runs the program.
#[test]
fn ubbnode_accepts_a_spawn_service() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        &format!(
            r#"
{}services {{
    http {{
        address tcp "127.0.0.1" 0
    }}
    spawn "WX" {{
        command "/bin/cat"
        address ax25 "N7LEM-3"
    }}
}}
"#,
            station_in_memory()
        ),
    );

    let child = spawn_ubbnode(&config);
    // Reaching the HTTP listener proves the config was accepted
    // and the station is up.
    http_answers(child.bound("HTTP", Duration::from_secs(10)).port());

    child.sigterm();
    let output = child.wait_exit(Duration::from_secs(10));
    assert!(
        output.status.success(),
        "ubbnode exit status: {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Two services cannot answer at one callsign.
#[test]
fn ubbnode_rejects_two_services_at_one_callsign() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        &format!(
            r#"
{}services {{
    bbs {{
        address ax25 "N7LEM-1"
    }}
    chat {{
        address ax25 "N7LEM-1"
    }}
}}
"#,
            station_in_memory()
        ),
    );

    let child = spawn_ubbnode(&config);
    let output = child.wait_exit(Duration::from_secs(5));
    assert!(!output.status.success(), "ubbnode must reject a conflicting callsign");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stderr, "Error: the BBS and chat are both configured at N7LEM-1\n");
}

/// A station whose engine is not there still serves everything that
/// does not need it, and still shuts down cleanly.  The attachment
/// keeps trying in the background rather than taking the station
/// down with it.
#[test]
fn ubbnode_boots_with_an_engine_that_is_not_answering() {
    let dir = tempfile::tempdir().unwrap();
    let [engine_port] = free_ports::<1>();
    let config = write_config(
        dir.path(),
        &format!(
            r#"
{}tnc {{
    address url "http://127.0.0.1:{engine_port}"
}}
services {{
    http {{
        address tcp "127.0.0.1" 0
    }}
}}
"#,
            station_in_memory()
        ),
    );

    let child = spawn_ubbnode(&config);
    http_answers(child.bound("HTTP", Duration::from_secs(10)).port());

    child.sigterm();
    let output = child.wait_exit(Duration::from_secs(10));
    assert!(
        output.status.success(),
        "ubbnode exit status: {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// An engine address that is not an endpoint stops the station at
/// startup, naming what the operator wrote.
#[test]
fn ubbnode_rejects_an_engine_address_that_is_not_an_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
station {
    id "N7LEM"
}
tnc {
    address url "not an endpoint"
}
"#,
    );

    let child = spawn_ubbnode(&config);
    let output = child.wait_exit(Duration::from_secs(10));
    assert!(!output.status.success(), "ubbnode must reject an unusable engine address");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("address url: 'not an endpoint' (not a gRPC endpoint"),
        "error names what the operator wrote, got: {stderr}"
    );
}

#[test]
fn check_says_what_ubbnode_would_run_and_exits() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
station {
    id "N7LEM"
}
daemon {
    address unix "/run/stationd/sessions.sock"
}
services {
    telnet {
        address tcp "127.0.0.1" 8010
    }
}
"#,
    );

    let output = spawn_ubbnode_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "station: N7LEM\ntnc: not attached\ndaemon: unix:/run/stationd/sessions.sock\ntelnet: 127.0.0.1:8010\n"
    );
}

#[test]
fn check_reports_the_work_factor_passwords_are_hashed_at() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        "station {\n    id \"N7LEM\"\n    password_hash {\n        memory_kib 65536\n        passes 3\n        lanes 4\n    }\n}\n",
    );

    let output = spawn_ubbnode_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "station: N7LEM\ntnc: not attached\npassword_hash: memory_kib 65536, passes 3, lanes 4\n"
    );
}

#[test]
fn check_reports_a_daemon_section_and_fails() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        "station {\n    id \"N7LEM\"\n}\nsessions {\n    address unix \"/tmp/x\"\n}\n",
    );

    let output = spawn_ubbnode_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr,
        "Error: Failed to parse config: configuration has sections another binary reads:\n  line 4: sessions at the top level belongs in the stationd daemon's config (stationd.kdl)\n"
    );
}

#[test]
fn the_reference_config_passes_check() {
    let dir = tempfile::tempdir().unwrap();
    let examples = urf::config::reference::examples("ubbnode");
    assert_eq!(examples.len(), 1);
    let config = write_config(dir.path(), &examples[0]);

    let output = spawn_ubbnode_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        [
            "station: N7LEM",
            "tnc: http://127.0.0.1:9100",
            "daemon: unix:/run/stationd/sessions.sock",
            "tls: self-signed certificate",
            "node: answers at LEM (quality 200)",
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
            "aprs: at http://127.0.0.1:60053",
            "",
        ]
        .join("\n")
    );
}

fn http_answers(port: u16) {
    let mut http = connect(port, Duration::from_secs(10));
    http.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").unwrap();
    let mut response = String::new();
    http.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    http.read_to_string(&mut response).expect("read HTTP response");
    assert!(response.starts_with("HTTP/1.1 200"), "expected 200, got: {response:.120}");
}

#[test]
fn kz2x_passes_check() {
    let dir = tempfile::tempdir().unwrap();
    let config =
        write_config(dir.path(), include_str!("../../docs/stationd/stations/kz2x/ubbnode.kdl"));

    let output = spawn_ubbnode_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        [
            "station: KZ2X",
            "tnc: unix:/run/packetd/sessions.sock",
            "daemon: unix:/run/stationd/sessions.sock",
            "tls: self-signed certificate",
            "node: answers at KZNODE (quality 200)",
            "telnet: [::]:23, [::]:992 (tls)",
            "ssh: [::]:22",
            "http: 127.0.0.1:8080",
            "finger: [::]:79",
            "convers: answers at KZ2X-7, KZCONV (quality 180)",
            "spawn TIP: /opt/local/sbin/axpad, answers at KZ2X-1, KZPAD (quality 235)",
            "spawn TTYLINK: /opt/local/sbin/ttylinkd -f /opt/local/etc/ax25/ttylinkd.conf, answers at KZ2X-4",
            "beacon ID: to ID as KZ2X-1 on port vhf0 every 30m",
            "beacon BEACON: to BEACON on port vhf0 every 1h",
            "aprs: at http://127.0.0.1:60053",
            "",
        ]
        .join("\n")
    );
}

#[test]
fn check_says_what_kz2x_would_run() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_ubbnode"))
        .args([
            "--check",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/stationd/stations/kz2x/ubbnode.kdl"),
        ])
        .output()
        .unwrap();
    assert_eq!(
        (output.status.code(), String::from_utf8_lossy(&output.stdout).as_ref()),
        (
            Some(0),
            "station: KZ2X\n\
             tnc: unix:/run/packetd/sessions.sock\n\
             daemon: unix:/run/stationd/sessions.sock\n\
             tls: self-signed certificate\n\
             node: answers at KZNODE (quality 200)\n\
             telnet: [::]:23, [::]:992 (tls)\n\
             ssh: [::]:22\n\
             http: 127.0.0.1:8080\n\
             finger: [::]:79\n\
             convers: answers at KZ2X-7, KZCONV (quality 180)\n\
             spawn TIP: /opt/local/sbin/axpad, answers at KZ2X-1, KZPAD (quality 235)\n\
             spawn TTYLINK: /opt/local/sbin/ttylinkd -f /opt/local/etc/ax25/ttylinkd.conf, \
             answers at KZ2X-4\n\
             beacon ID: to ID as KZ2X-1 on port vhf0 every 30m\n\
             beacon BEACON: to BEACON on port vhf0 every 1h\n\
             aprs: at http://127.0.0.1:60053\n"
        ),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
