// SPDX-License-Identifier: MIT

//! A person calls, and a person answers.
//!
//! Design: [keyboard-to-keyboard](/docs/design/keyboard-to-keyboard.md)
//!
//! The whole of the epic in one test: two ukza on one ether, a
//! ttylinkd registered at a talk address on the first, an operator
//! attached to its terminal port, and a caller on the second reaching
//! them over AX.25.  The ukza binaries are found where `UKZA_BIN`
//! points; `tools/interop.sh` runs this.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use testkit::ukza::{Bins, Ether, Station, Ukza};
use testkit::{Telnet, log_dir, write_file};

#[test]
#[ignore = "stands a live ukza up: tools/interop.sh"]
fn a_caller_reaches_an_operator_at_the_keyboard() {
    let bins = Bins::from_env();
    let dir = log_dir();

    // One ether, on one channel, for both stations to hear.
    let ether = Ether::start(&bins, &dir, &["2m"]);

    // The station that answers, and the one that calls.
    let answering = Ukza::start(&bins, &dir, &Station::new("KZ2X", &ether.url).port("vhf", "2m"));
    let calling = Ukza::start(&bins, &dir, &Station::new("W1AW", &ether.url).port("vhf", "2m"));

    // ttylinkd answers at KZ2X-2 and takes operators on its own port.
    let config = write_file(
        &dir,
        "ttylinkd.kdl",
        &format!(
            r#"
daemon {{
    address url "{}"
}}

talk {{
    address ax25 "KZ2X-2"
    at_once 1
    offer "*** call from"
    away "Nobody is at the keyboard.  Please leave mail."
    operator {{
        address tcp "127.0.0.1" 0
    }}
}}
"#,
            answering.sessions.url()
        ),
    );
    let ttylinkd = testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_ttylinkd")),
        &[config.to_str().unwrap()],
        &dir.join("ttylinkd.log"),
        &[("RUST_LOG", "info")],
    );
    ttylinkd.says("ttylinkd answers at ", Duration::from_secs(10));
    let terminals = ttylinkd.bound("ttylinkd", Duration::from_secs(10)).port();

    // A person sits down at the keyboard.
    let mut operator = Telnet::connect(terminals, Duration::from_secs(10));
    ttylinkd.says("attached a terminal from ", Duration::from_secs(10));

    // W1AW calls KZ2X-2 and says something.
    let caller = Command::new(bins.call())
        .args([
            "KZ2X-2",
            "--from",
            "W1AW",
            "--protocol",
            "ax25",
            "--port",
            "vhf",
            "--sessions",
            &calling.sessions.url(),
            "--send",
            "hello from W1AW",
            "--seconds",
            "20",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run call");

    // The offer names who is calling, and what they typed follows it.
    let offered = operator.expect("*** call from", Duration::from_secs(40));
    assert!(
        offered.contains("*** call from W1AW"),
        "the offer says who is calling, so the operator can decide: {offered:?}"
    );
    operator.say("go ahead");
    operator.expect("hello from W1AW", Duration::from_secs(40));

    let out = caller.wait_with_output().expect("the call ends");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        stdout.contains("go ahead"),
        "what the operator typed reaches the caller: {stdout:?}\nttylinkd:\n{}",
        ttylinkd.tail()
    );
}
