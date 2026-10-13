// SPDX-License-Identifier: ISC

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use testkit::packetd::{Bins, Ether, Packetd, Station};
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
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_caller_reaches_the_program_at_the_emulated_tnc() {
    let bins = Bins::from_env();
    let dir = log_dir();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let answering =
        Packetd::start(&bins, &dir, "n7lem", &Station::new("N7LEM", &ether.at).port("vhf", "2m"));
    let calling =
        Packetd::start(&bins, &dir, "w1aw", &Station::new("W1AW", &ether.at).port("vhf", "2m"));

    let pty = dir.join("tnc0");
    let config = write_file(
        &dir,
        "kissemud.kdl",
        &format!(
            r#"
daemon {{
    address url "{}"
}}
tnc_emu_port {{
    id "N7LEM-7"
    pty_path "{}"
    port "vhf"
}}
"#,
            answering.sessions.url(),
            pty.display()
        ),
    );
    let kissemud = testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_kissemud")),
        &[config.to_str().unwrap()],
        &dir.join("kissemud.log"),
        &[("RUST_LOG", "debug")],
    );
    kissemud.says("TNC emulator answers calls to N7LEM-7", Duration::from_secs(10));

    let mut terminal = OpenOptions::new().read(true).write(true).open(&pty).unwrap();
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

    expect(&mut terminal, &mut seen, "*** CONNECTED to W1AW\r\n", Duration::from_secs(40));
    expect(&mut terminal, &mut seen, "hello from W1AW", Duration::from_secs(40));

    terminal.write_all(b"K\r").unwrap();
    terminal.write_all(b"go ahead\r").unwrap();

    let out = caller.wait_with_output().expect("the call ends");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        stdout.contains("go ahead"),
        "what the program typed reaches the caller: {stdout:?}\ncaller: {}\nkissemud:\n{}",
        String::from_utf8_lossy(&out.stderr),
        kissemud.tail()
    );
}

fn kissemud(dir: &Path, name: &str, sessions: &str, ports: &str) -> testkit::process::ChildGuard {
    let config = write_file(
        dir,
        &format!("{name}.kdl"),
        &format!("daemon {{\n    address url \"{sessions}\"\n}}\n{ports}"),
    );
    testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_kissemud")),
        &[config.to_str().unwrap()],
        &dir.join(format!("{name}.log")),
        &[("RUST_LOG", "debug")],
    )
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn what_one_tnc_sends_unproto_another_monitors() {
    let bins = Bins::from_env();
    let dir = log_dir();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let near =
        Packetd::start(&bins, &dir, "n7lem", &Station::new("N7LEM", &ether.at).port("vhf", "2m"));
    let far =
        Packetd::start(&bins, &dir, "w1aw", &Station::new("W1AW", &ether.at).port("vhf", "2m"));

    let sending = dir.join("tnc0");
    let hearing = dir.join("tnc1");
    let sender = kissemud(
        &dir,
        "sender",
        &near.sessions.url(),
        &format!(
            "tnc_emu_port {{\n    id \"N7LEM-7\"\n    pty_path \"{}\"\n    port \"vhf\"\n}}\n",
            sending.display()
        ),
    );
    let listener = kissemud(
        &dir,
        "listener",
        &far.sessions.url(),
        &format!(
            "tnc_emu_port {{\n    id \"W1AW-7\"\n    pty_path \"{}\"\n    port \"vhf\"\n}}\n",
            hearing.display()
        ),
    );
    sender.says("TNC emulator answers calls to N7LEM-7", Duration::from_secs(10));
    listener.says("TNC emulator answers calls to W1AW-7", Duration::from_secs(10));

    let mut monitoring = OpenOptions::new().read(true).write(true).open(&hearing).unwrap();
    raw(&monitoring);
    let mut heard = String::new();
    expect(&mut monitoring, &mut heard, "cmd: ", Duration::from_secs(10));
    monitoring.write_all(b"ECHO OFF\rMON ON\r").unwrap();
    expect(&mut monitoring, &mut heard, "cmd: cmd: ", Duration::from_secs(10));

    let mut sending = OpenOptions::new().read(true).write(true).open(&sending).unwrap();
    raw(&sending);
    let mut seen = String::new();
    expect(&mut sending, &mut seen, "cmd: ", Duration::from_secs(10));
    sending.write_all(b"ECHO OFF\rUNPROTO CQ VIA WIDE1-1\rK\rhello all\r").unwrap();

    expect(
        &mut monitoring,
        &mut heard,
        "N7LEM-7>CQ,WIDE1-1:hello all\r\n",
        Duration::from_secs(30),
    );
}

fn host_reply(terminal: &mut std::fs::File) -> Vec<u8> {
    let mut byte = [0u8; 1];
    let mut reply = Vec::new();
    for _ in 0..2 {
        terminal.read_exact(&mut byte).unwrap();
        reply.push(byte[0]);
    }
    match reply[1] {
        0 => {}
        1..=5 => loop {
            terminal.read_exact(&mut byte).unwrap();
            reply.push(byte[0]);
            if byte[0] == 0 {
                break;
            }
        },
        _ => {
            terminal.read_exact(&mut byte).unwrap();
            reply.push(byte[0]);
            let mut data = vec![0u8; usize::from(byte[0]) + 1];
            terminal.read_exact(&mut data).unwrap();
            reply.extend_from_slice(&data);
        }
    }
    reply
}

fn host_command(terminal: &mut std::fs::File, channel: u8, command: &[u8]) -> Vec<u8> {
    let mut frame = vec![channel, 1, (command.len() - 1) as u8];
    frame.extend_from_slice(command);
    terminal.write_all(&frame).unwrap();
    host_reply(terminal)
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_caller_reaches_the_host_program_at_a_wa8ded_tnc() {
    let bins = Bins::from_env();
    let dir = log_dir();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let answering =
        Packetd::start(&bins, &dir, "n7lem", &Station::new("N7LEM", &ether.at).port("vhf", "2m"));
    let calling =
        Packetd::start(&bins, &dir, "w1aw", &Station::new("W1AW", &ether.at).port("vhf", "2m"));

    let pty = dir.join("tnc0");
    let kissemud = kissemud(
        &dir,
        "kissemud",
        &answering.sessions.url(),
        &format!(
            "tnc_emu_port {{\n    id \"N7LEM-7\"\n    pty_path \"{}\"\n    port \"vhf\"\n    mode \"wa8ded\"\n}}\n",
            pty.display()
        ),
    );
    kissemud.says("TNC emulator answers calls to N7LEM-7", Duration::from_secs(10));

    let mut terminal = OpenOptions::new().read(true).write(true).open(&pty).unwrap();
    raw(&terminal);
    terminal.write_all(b"\x11\x18\x1bJHOST1\r").unwrap();
    assert_eq!(host_command(&mut terminal, 1, b"G"), [1, 0]);
    assert_eq!(host_command(&mut terminal, 0, b"I"), b"\x00\x01N7LEM-7\x00");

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

    let deadline = Instant::now() + Duration::from_secs(40);
    let mut status = Vec::new();
    let mut data = Vec::new();
    while !String::from_utf8_lossy(&data).contains("hello from W1AW") {
        assert!(
            Instant::now() < deadline,
            "no call and data within 40s; status {:?}, data {:?}\nkissemud:\n{}",
            String::from_utf8_lossy(&status),
            String::from_utf8_lossy(&data),
            kissemud.tail()
        );
        let reply = host_command(&mut terminal, 1, b"G");
        match reply[1] {
            3 => status.extend_from_slice(&reply[2..reply.len() - 1]),
            7 => data.extend_from_slice(&reply[3..]),
            _ => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    assert_eq!(String::from_utf8_lossy(&status), "(1) CONNECTED to W1AW");

    terminal.write_all(&[1, 0, 8]).unwrap();
    terminal.write_all(b"go ahead\r").unwrap();
    assert_eq!(host_reply(&mut terminal), [1, 0]);

    let out = caller.wait_with_output().expect("the call ends");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        stdout.contains("go ahead"),
        "what the host program sent reaches the caller: {stdout:?}\ncaller: {}\nkissemud:\n{}",
        String::from_utf8_lossy(&out.stderr),
        kissemud.tail()
    );
}
