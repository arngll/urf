// SPDX-License-Identifier: ISC

//! A person calls, and a person answers.
//!
//! Design: [keyboard-to-keyboard](/docs/stationd/design/keyboard-to-keyboard.md)
//!
//! The whole of the epic in one test: two packetd on one ether, a
//! ttylinkd registered at a talk address on the first, an operator
//! attached to its terminal port, and a caller on the second reaching
//! them over AX.25.  The packetd binaries are found where `PACKETD_BIN`
//! points; `tools/interop.sh` runs this.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use testkit::packetd::{Address, Bins, Ether, Packetd, Station};
use testkit::{ChildGuard, Telnet, log_dir, write_file};
use urf::types::station;

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_caller_reaches_an_operator_at_the_keyboard() {
    let bins = Bins::from_env();
    let dir = log_dir();

    // One ether, on one channel, for both stations to hear.
    let ether = Ether::start(&bins, &dir, &["2m"]);

    // The station that answers, and the one that calls.
    let answering =
        Packetd::start(&bins, &dir, "kz2x", &Station::new("KZ2X", &ether.at).port("vhf", "2m"));
    let calling =
        Packetd::start(&bins, &dir, "w1aw", &Station::new("W1AW", &ether.at).port("vhf", "2m"));

    let ttylinkd = ttylinkd(&dir, &answering.sessions);
    let terminals = ttylinkd.bound("ttylinkd", Duration::from_secs(10)).port();

    let mut stranger = Telnet::connect(terminals, Duration::from_secs(10));
    stranger.expect("callsign: ", Duration::from_secs(10));
    stranger.say("W1AW");
    stranger.expect("ttylinkd: not an operator here.", Duration::from_secs(10));
    let mut guessing = Telnet::connect(terminals, Duration::from_secs(10));
    guessing.expect("callsign: ", Duration::from_secs(10));
    guessing.say("kz2x");
    guessing.expect("password: ", Duration::from_secs(10));
    guessing.say("wrong");
    guessing.expect("ttylinkd: login failed.", Duration::from_secs(10));

    let mut operator = operator_at(terminals);
    ttylinkd.says("operator KZ2X (0) attached a terminal from ", Duration::from_secs(10));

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
    operator.expect("*** call from W1AW", Duration::from_secs(40));
    operator.say("go ahead");
    operator.expect("hello from W1AW", Duration::from_secs(40));

    let out = caller.wait_with_output().expect("the call ends");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        stdout.contains("KZ2X here.  Go ahead.") && stdout.contains("go ahead"),
        "what the operator typed reaches the caller: {stdout:?}\nttylinkd:\n{}",
        ttylinkd.tail()
    );
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_caller_reaches_the_operator_once_the_engine_restarts() {
    let bins = Bins::from_env();
    let dir = log_dir();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let socket = testkit::socket_at(&dir, "kz2x.sock");
    let station = Station::new("KZ2X", &ether.at).sessions_at(&socket).port("vhf", "2m");
    let answering = Packetd::start(&bins, &dir, "kz2x", &station);
    let calling =
        Packetd::start(&bins, &dir, "w1aw", &Station::new("W1AW", &ether.at).port("vhf", "2m"));
    let ttylinkd = ttylinkd(&dir, &answering.sessions);
    let terminals = ttylinkd.bound("ttylinkd", Duration::from_secs(10)).port();
    let mut operator = operator_at(terminals);

    drop(answering);
    let _again = Packetd::start(&bins, &dir, "kz2x-again", &station);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let (_, _, stderr) = bins.place_call(&[
            "KZ2X-2",
            "--from",
            "W1AW",
            "--port",
            "vhf",
            "--sessions",
            &calling.sessions.url(),
            "--send",
            "hello again",
            "--seconds",
            "5",
        ]);
        if operator.try_expect("*** call from W1AW", Duration::from_secs(5)).is_ok() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no call reached the operator after the engine restarted: {stderr}\nttylinkd:\n{}",
            ttylinkd.tail()
        );
    }
}

fn operator_identity(dir: &Path) -> PathBuf {
    let identity = dir.join("identity.db");
    let kz2x = station::Callsign::new("KZ2X").unwrap();
    let credentials = urf::identity::Credentials::new(
        &mut rand::rng(),
        &urf::identity::Params::new(8, 1, 1, None).unwrap(),
        &kz2x,
        "secret",
    )
    .unwrap();
    urf::identity::store::Handle::open(&identity)
        .unwrap()
        .update(&kz2x, move |record| record.set(credentials))
        .unwrap();
    identity
}

fn ttylinkd(dir: &Path, engine: &Address) -> ChildGuard {
    let identity = operator_identity(dir);

    // ttylinkd answers at KZ2X-2 and takes operators on its own port.
    let config = write_file(
        dir,
        "ttylinkd.kdl",
        &format!(
            r#"
daemon {{
    address {}
}}

talk {{
    address ax25 "KZ2X-2"
    at_once 1
    offer "*** call from"
    away "Nobody is at the keyboard.  Please leave mail."
    operator {{
        address tcp "127.0.0.1" 0
        callsign "KZ2X"
        identity "{}"
    }}
}}
"#,
            engine.kdl(),
            identity.display()
        ),
    );
    let ttylinkd = testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_ttylinkd")),
        &[config.to_str().unwrap()],
        &dir.join("ttylinkd.log"),
        &[("RUST_LOG", "info")],
    );
    ttylinkd.says("ttylinkd answers at ", Duration::from_secs(10));
    ttylinkd
}

fn operator_at(terminals: u16) -> Telnet {
    let mut operator = Telnet::connect(terminals, Duration::from_secs(10));
    operator.expect("callsign: ", Duration::from_secs(10));
    operator.say("kz2x");
    operator.expect("password: ", Duration::from_secs(10));
    operator.say("secret");
    operator.expect("ttylinkd: KZ2X, waiting for a call.", Duration::from_secs(10));
    operator
}
