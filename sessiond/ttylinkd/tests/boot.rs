// SPDX-License-Identifier: MIT

use std::io::Write;
use std::path::Path;
use std::time::Duration;

#[test]
#[ignore]
fn ttylinkd_stops_gracefully_when_signaled_while_it_reads_its_config() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("ttylinkd.kdl");
    rustix::fs::mkfifoat(rustix::fs::CWD, &config, rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR)
        .unwrap();

    let child = testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_ttylinkd")),
        &[config.to_str().expect("a path in UTF-8")],
        &dir.path().join("ttylinkd.log"),
        &[],
    );
    let fifo = testkit::wait::tried(Duration::from_secs(10), || {
        rustix::fs::open(
            &config,
            rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::NONBLOCK,
            rustix::fs::Mode::empty(),
        )
    })
    .expect("ttylinkd opens its config");

    child.sigterm();
    let sessions = dir.path().join("sessions.sock");
    let _ = std::fs::File::from(fifo).write_all(
        format!(
            "daemon {{\n    address unix \"{}\"\n}}\ntalk {{\n    address ax25 \"KZ2X-2\"\n    at_once 1\n    operator {{\n        address tcp \"127.0.0.1\" 0\n        callsign \"KZ2X\"\n        identity \"{}\"\n    }}\n}}\n",
            sessions.display(),
            dir.path().join("identity.db").display()
        )
        .as_bytes(),
    );
    let output = child.wait_exit(Duration::from_secs(10));
    let stdout = testkit::process::plain(&String::from_utf8_lossy(&output.stdout));
    let said: Vec<&str> = stdout
        .lines()
        .filter_map(|line| line.split_once(" log: ")?.1.split_once(" log.target=\"ttylinkd\""))
        .map(|(message, _)| message)
        .collect();
    let answering = format!("ttylinkd answers at KZ2X-2 through unix:{}", sessions.display());
    assert_eq!(
        (output.status.code(), &said[said.len().saturating_sub(3)..]),
        (
            Some(0),
            &[answering.as_str(), "Shutdown signal received", "Shutdown complete."][..]
        ),
        "status: {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}
