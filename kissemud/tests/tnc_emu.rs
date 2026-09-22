// SPDX-License-Identifier: MIT

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use testkit::ukza::{Bins, Ether, Station, Ukza};
use testkit::{log_dir, write_file};

fn raw(terminal: &std::fs::File) {
    use nix::sys::termios::{SetArg, cfmakeraw, tcgetattr, tcsetattr};
    let mut settings = tcgetattr(terminal.as_fd()).unwrap();
    cfmakeraw(&mut settings);
    tcsetattr(terminal.as_fd(), SetArg::TCSANOW, &settings).unwrap();
}

fn expect(terminal: &mut std::fs::File, seen: &mut String, needle: &str, within: Duration) {
    let deadline = Instant::now() + within;
    let mut buf = [0u8; 1024];
    while !seen.contains(needle) {
        assert!(
            Instant::now() < deadline,
            "no {needle:?} on the PTY within {within:?}; seen:\n{seen}"
        );
        match terminal.read(&mut buf) {
            Ok(0) => panic!("the PTY closed before {needle:?}; seen:\n{seen}"),
            Ok(n) => seen.push_str(&String::from_utf8_lossy(&buf[..n])),
            Err(e) => panic!("reading the PTY: {e}; seen:\n{seen}"),
        }
    }
}

#[test]
#[ignore = "stands a live ukza up: tools/interop.sh"]
fn a_caller_reaches_the_program_at_the_emulated_tnc() {
    let bins = Bins::from_env();
    let dir = log_dir();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let answering = Ukza::start(
        &bins,
        &dir,
        &Station::new("N7LEM", &ether.url).port("vhf", "2m"),
    );
    let calling = Ukza::start(
        &bins,
        &dir,
        &Station::new("W1AW", &ether.url).port("vhf", "2m"),
    );

    let pty = dir.join("tnc0");
    let config = write_file(
        &dir,
        "utncemud.kdl",
        &format!(
            r#"
daemon {{
    address url "{}"
}}
tnc_emu_port {{
    id "N7LEM-7"
    pty_path "{}"
}}
"#,
            answering.sessions.url(),
            pty.display()
        ),
    );
    let utncemud = testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_utncemud")),
        &[config.to_str().unwrap()],
        &dir.join("utncemud.log"),
        &[("RUST_LOG", "debug")],
    );
    utncemud.says(
        "TNC emulator answers calls to N7LEM-7",
        Duration::from_secs(10),
    );

    let mut terminal = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&pty)
        .unwrap();
    raw(&terminal);
    let mut seen = String::new();
    expect(&mut terminal, &mut seen, "cmd: ", Duration::from_secs(10));

    let caller = Command::new(bins.call())
        .args([
            "N7LEM-7",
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

    expect(
        &mut terminal,
        &mut seen,
        "*** CONNECTED to W1AW\r\n",
        Duration::from_secs(40),
    );
    expect(
        &mut terminal,
        &mut seen,
        "hello from W1AW",
        Duration::from_secs(40),
    );

    terminal.write_all(b"K\r").unwrap();
    terminal.write_all(b"go ahead\r").unwrap();

    let out = caller.wait_with_output().expect("the call ends");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        stdout.contains("go ahead"),
        "what the program typed reaches the caller: {stdout:?}\ncaller: {}\nutncemud:\n{}",
        String::from_utf8_lossy(&out.stderr),
        utncemud.tail()
    );
}
