// SPDX-License-Identifier: ISC

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use testkit::packetd::{Bins, Ether, Packetd, Station};
use testkit::{log_dir, write_file};

fn raw(terminal: &std::fs::File) {
    use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};
    let mut settings = tcgetattr(terminal).unwrap();
    settings.make_raw();
    tcsetattr(terminal, OptionalActions::Now, &settings).unwrap();
}

fn read_by(
    mut terminal: &std::fs::File,
    buf: &mut [u8],
    deadline: Instant,
) -> std::io::Result<usize> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let left = deadline.saturating_duration_since(Instant::now());
    let timeout = Timespec::try_from(left).ok();
    match poll(&mut [PollFd::new(&terminal, PollFlags::IN)], timeout.as_ref())? {
        0 => Err(std::io::ErrorKind::TimedOut.into()),
        _ => terminal.read(buf),
    }
}

fn read_exact_by(
    terminal: &std::fs::File,
    buf: &mut [u8],
    deadline: Instant,
) -> std::io::Result<()> {
    let mut filled = 0;
    while filled < buf.len() {
        match read_by(terminal, &mut buf[filled..], deadline)? {
            0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            n => filled += n,
        }
    }
    Ok(())
}

fn expect(terminal: &mut std::fs::File, seen: &mut String, needle: &str, within: Duration) {
    let deadline = Instant::now() + within;
    let mut buf = [0u8; 1024];
    while !seen.contains(needle) {
        match read_by(terminal, &mut buf, deadline) {
            Ok(0) => panic!("the PTY closed before {needle:?}; seen:\n{seen}"),
            Ok(n) => seen.push_str(&String::from_utf8_lossy(&buf[..n])),
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                panic!("no {needle:?} on the PTY within {within:?}; seen:\n{seen}")
            }
            Err(e) => panic!("reading the PTY: {e}; seen:\n{seen}"),
        }
    }
}

#[test]
fn a_silent_pty_fails_the_expectation_by_its_deadline() {
    use rustix::pty::{OpenptFlags, openpt, ptsname, unlockpt};
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    unlockpt(&master).unwrap();
    let name = ptsname(&master, Vec::new()).unwrap().into_string().unwrap();
    let slave = OpenOptions::new().read(true).write(true).open(name).unwrap();
    let mut terminal = std::fs::File::from(master);
    let (failed, failure) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut seen = String::new();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            expect(&mut terminal, &mut seen, "cmd: ", Duration::from_millis(200))
        }));
        let message = outcome.err().and_then(|panic| panic.downcast::<String>().ok());
        failed.send(message.map(|message| *message)).unwrap();
    });
    assert_eq!(
        failure.recv_timeout(Duration::from_secs(5)),
        Ok(Some("no \"cmd: \" on the PTY within 200ms; seen:\n".to_string()))
    );
    drop(slave);
}

fn call_n7lem_7(bins: &Bins, sessions: &str) -> (bool, String, String) {
    bins.place_call(&[
        "N7LEM-7",
        "--from",
        "W1AW",
        "--protocol",
        "ax25",
        "--port",
        "vhf",
        "--sessions",
        sessions,
        "--send",
        "hello from W1AW",
        "--seconds",
        "5",
    ])
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_station_calling_the_tnc_is_not_answered() {
    let bins = Bins::from_env();
    let dir = log_dir();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let near =
        Packetd::start(&bins, &dir, "n7lem", &Station::new("N7LEM", &ether.at).port("vhf", "2m"));
    let calling =
        Packetd::start(&bins, &dir, "w1aw", &Station::new("W1AW", &ether.at).port("vhf", "2m"));

    let pty = dir.join("tnc0");
    let kissemud = kissemud(
        &dir,
        "kissemud",
        &near.sessions.url(),
        &format!(
            "tnc_emu_port {{\n    id \"N7LEM-7\"\n    pty_path \"{}\"\n    port \"vhf\"\n}}\n",
            pty.display()
        ),
    );
    kissemud.says("TNC emulator started", Duration::from_secs(10));

    let mut terminal = OpenOptions::new().read(true).write(true).open(&pty).unwrap();
    raw(&terminal);
    let mut seen = String::new();
    expect(&mut terminal, &mut seen, "cmd: ", Duration::from_secs(10));
    terminal.write_all(b"ECHO OFF\r").unwrap();
    expect(&mut terminal, &mut seen, "ECHO OFFcmd: ", Duration::from_secs(10));

    let (connected, stdout, stderr) = call_n7lem_7(&bins, &calling.sessions.url());
    assert_eq!(
        (connected, stdout.as_str(), stderr.as_str()),
        (false, "", "call failed: timed out\n"),
        "kissemud:\n{}",
        kissemud.tail()
    );

    terminal.write_all(b"STATUS\r").unwrap();
    expect(&mut terminal, &mut seen, "A: DISCONNECTED \r\ncmd: ", Duration::from_secs(10));
    assert_eq!(seen, "cmd: ECHO OFFcmd: A: DISCONNECTED \r\ncmd: ");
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
    sender.says("TNC emulator started", Duration::from_secs(10));
    listener.says("TNC emulator started", Duration::from_secs(10));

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
    sending.write_all(b"\x03MYCALL N7LEM\rK\rhello all\r").unwrap();

    expect(&mut monitoring, &mut heard, "N7LEM>CQ,WIDE1-1:hello all\r\n", Duration::from_secs(30));
}

fn host_reply(terminal: &std::fs::File) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut byte = [0u8; 1];
    let mut reply = Vec::new();
    for _ in 0..2 {
        read_exact_by(terminal, &mut byte, deadline).unwrap();
        reply.push(byte[0]);
    }
    match reply[1] {
        0 => {}
        1..=5 => loop {
            read_exact_by(terminal, &mut byte, deadline).unwrap();
            reply.push(byte[0]);
            if byte[0] == 0 {
                break;
            }
        },
        _ => {
            read_exact_by(terminal, &mut byte, deadline).unwrap();
            reply.push(byte[0]);
            let mut data = vec![0u8; usize::from(byte[0]) + 1];
            read_exact_by(terminal, &mut data, deadline).unwrap();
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
fn a_station_calling_a_wa8ded_tnc_is_not_answered() {
    let bins = Bins::from_env();
    let dir = log_dir();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let near =
        Packetd::start(&bins, &dir, "n7lem", &Station::new("N7LEM", &ether.at).port("vhf", "2m"));
    let calling =
        Packetd::start(&bins, &dir, "w1aw", &Station::new("W1AW", &ether.at).port("vhf", "2m"));

    let pty = dir.join("tnc0");
    let kissemud = kissemud(
        &dir,
        "kissemud",
        &near.sessions.url(),
        &format!(
            "tnc_emu_port {{\n    id \"N7LEM-7\"\n    pty_path \"{}\"\n    port \"vhf\"\n    mode \"wa8ded\"\n}}\n",
            pty.display()
        ),
    );
    kissemud.says("TNC emulator started", Duration::from_secs(10));

    let mut terminal = OpenOptions::new().read(true).write(true).open(&pty).unwrap();
    raw(&terminal);
    terminal.write_all(b"\x11\x18\x1bJHOST1\r").unwrap();
    assert_eq!(host_command(&mut terminal, 1, b"G"), [1, 0]);
    assert_eq!(host_command(&mut terminal, 0, b"I"), b"\x00\x01N7LEM-7\x00");

    let (connected, stdout, stderr) = call_n7lem_7(&bins, &calling.sessions.url());
    assert_eq!(
        (connected, stdout.as_str(), stderr.as_str()),
        (false, "", "call failed: timed out\n"),
        "kissemud:\n{}",
        kissemud.tail()
    );

    assert_eq!(host_command(&mut terminal, 255, b"G"), [255, 1, 0]);
    assert_eq!(host_command(&mut terminal, 1, b"G"), [1, 0]);
    assert_eq!(host_command(&mut terminal, 1, b"L"), b"\x01\x010 0 0 0 0 0\x00");
}
