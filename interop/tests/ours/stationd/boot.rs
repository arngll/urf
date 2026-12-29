// SPDX-License-Identifier: ISC

//! Tests that run the stationd program: that it boots and shuts down.
//!
//! Design: [session-daemon](/docs/Archive/session-daemon.md).

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use testkit::packetd::Bins;
use testkit::{ChildGuard, write_file};

use interop::stationd as support;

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
    let config = write_config(dir.path(), &support::in_memory(dir.path()));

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
    let _ = std::fs::File::from(fifo).write_all(support::in_memory(dir.path()).as_bytes());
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
            r#"{}tnc {{
    control unix "{}"
    address unix "{}"
    descriptors unix "{}"
}}
"#,
            support::in_memory(dir.path()),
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
    let [modem, ipmodemd, packetd, aprsd] =
        ["modem", "ipmodemd", "packetd", "aprsd"].map(|name| executable(dir.path(), name));
    let config = write_config(
        dir.path(),
        &format!(
            r#"
station {{
    id "N7LEM"
    storage "{dir}/data"
    sockets "{dir}/sockets"
}}
tnc {{
    control unix "{dir}/control.sock"
    address unix "{dir}/sessions.sock"
    descriptors unix "{dir}/descriptors.sock"
}}
programs {{
    modem "{modem}"
    ipmodemd "{ipmodemd}"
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
        format!("ipmodemd ({ipmodemd})"),
        format!("packetd ({packetd})"),
    ];
    let pids = supervised(&said, ": pid ");
    assert_eq!(pids[..3], started, "{said}");
    let services: Vec<_> =
        pids[3..].iter().filter_map(|pid| Some(pid.split_once(" (")?.0)).collect();
    assert_eq!(services, ["userd", "messagesd"], "{said}");
    assert_eq!(
        supervised(&said, " stopped: "),
        ["messagesd", "userd", "packetd", "ipmodemd", "modem"],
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
    sockets "{dir}/sockets"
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
    let station = in_memory(dir.path(), "");
    let config =
        write_config(dir.path(), &format!("{station}programs {{\n    modem \"nonesuch\"\n}}\n"));
    let child = spawn_stationd(&config);
    let beside = Bins::from_env().bin("stationd").with_file_name("nonesuch");
    child.says(&format!("modem: cannot run {}: ", beside.display()), Duration::from_secs(10));
    exited_cleanly(child);
}

fn in_memory(dir: &Path, services: &str) -> String {
    format!("{}services {{\n{services}}}\n", support::in_memory(dir))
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
            dir.path(),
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
    let config = write_config(dir.path(), &in_memory(dir.path(), ""));
    let ports = write_file(dir.path(), "another.ports", "another's");
    let output = testkit::process::spawn_with(
        &Bins::from_env().bin("stationd"),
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
    let data = dir.path().join("data");
    support::add_user(&data, "VK2DOT", "secret");
    let services = "services {\n    relay {\n        address tcp \"127.0.0.1\" 0\n    }\n    bbs {\n    }\n}\n";
    let config = write_config(dir.path(), &(support::station(&data) + services));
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
        &in_memory(
            dir.path(),
            &format!(
                "    bbs {{\n        smtp {{\n            address tcp \"127.0.0.1\" 0 {{\n                tls {{\n                    cert \"{}\"\n                    key \"{}\"\n                }}\n            }}\n        }}\n    }}\n",
                cert.display(),
                key.display()
            ),
        ),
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
        &in_memory(
            dir.path(),
            r#"    bbs {
        address ax25 "N7LEM-1"
    }
    chat {
        address ax25 "N7LEM-1"
    }
"#,
        ),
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
        "station {\n    id \"N7LEM\"\n    storage \"/var/lib/urf\"\n    sockets \"/run/urf\"\n}\ntnc {\n    address unix \"/run/packetd/sessions.sock\"\n}\n",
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

#[test]
fn stationd_refuses_a_packetd_address_that_is_not_an_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        "station {\n    id \"N7LEM\"\n    storage \"/var/lib/urf\"\n    sockets \"/run/urf\"\n}\ntnc {\n    control unix \"/run/packetd-control/control.sock\"\n    descriptors unix \"/run/packetd/descriptors.sock\"\n    address url \"not an endpoint\"\n}\n",
    );
    let output = spawn_stationd(&config).wait_exit(Duration::from_secs(10));
    assert!(!output.status.success(), "stationd must refuse an unusable packetd address");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("tnc.address: 'not an endpoint' (invalid uri character)"),
        "the error names what the operator wrote: {stderr}"
    );
}
