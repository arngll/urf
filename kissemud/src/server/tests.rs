// SPDX-License-Identifier: ISC

use std::io::Read;

use urf::ax25::wire::{Effective, Established, Path, Version};
use urf::packet::calls::Figures;
use urf::packet::link::{Link, Medium};
use urf::port;
use urf::station;

use super::*;
use crate::config::Streams;

async fn serve() -> (urf::dial::Address, mpsc::UnboundedReceiver<&'static str>) {
    let (called, overheard) = mpsc::unbounded_channel();
    let double = urf::packet::double::Double { called: Some(called), ..Default::default() };
    (urf::packet::double::serve_at(double).await, overheard)
}

async fn read_until(terminal: std::fs::File, needle: &'static str) -> (std::fs::File, String) {
    let reading = tokio::task::spawn_blocking(move || {
        let mut terminal = terminal;
        let mut seen = String::new();
        let mut buf = [0u8; 256];
        while !seen.contains(needle) {
            let n = terminal.read(&mut buf).unwrap();
            assert_ne!(n, 0, "the PTY closed before {needle:?}; seen {seen:?}");
            seen.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
        (terminal, seen)
    });
    tokio::time::timeout(Duration::from_secs(10), reading)
        .await
        .unwrap_or_else(|_| panic!("no {needle:?} on the PTY"))
        .unwrap()
}

fn tnc(dir: &std::path::Path) -> (Pty, Port) {
    let pty_path = dir.join("tnc0");
    let pty = open_pty(&PtyConfig { symlink_path: pty_path.clone() }).unwrap();
    let port = Port {
        enabled: true,
        pty_path,
        streams: Streams::default(),
        id: "N7LEM-7".parse::<station::Id>().unwrap(),
        port: "vhf".into(),
        mode: Mode::Tnc2,
    };
    (pty, port)
}

fn open(pty_path: &std::path::Path) -> std::fs::File {
    std::fs::OpenOptions::new().read(true).write(true).open(pty_path).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn three_ctrl_c_with_a_pause_on_each_side_leave_transparent_mode() {
    let (address, _overheard) = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let (pty, config) = tnc(dir.path());
    let pty_path = config.pty_path.clone();
    let emulating = tokio::spawn(tnc_emu_loop(pty, config, address));

    let (mut terminal, _) = read_until(open(&pty_path), "cmd: ").await;
    std::io::Write::write_all(&mut terminal, b"TRANS\r").unwrap();
    tokio::time::sleep(COMMAND_PAUSE * 2).await;
    std::io::Write::write_all(&mut terminal, b"\x03\x03\x03").unwrap();
    read_until(terminal, "\r\ncmd: ").await;
    emulating.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tnc_asks_packetd_for_no_listener_at_its_callsign_or_at_a_new_mycall() {
    let (address, mut overheard) = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let (pty, config) = tnc(dir.path());
    let pty_path = config.pty_path.clone();
    let emulating = tokio::spawn(tnc_emu_loop(pty, config, address));

    let (mut terminal, _) = read_until(open(&pty_path), "cmd: ").await;
    std::io::Write::write_all(&mut terminal, b"ECHO OFF\rMYCALL W1AW\rMON ON\r").unwrap();
    let (_terminal, seen) = read_until(terminal, "monitor\r\ncmd: ").await;

    assert_eq!(seen, "ECHO OFFcmd: cmd: *** MONITOR FAILED: packetd refused: monitor\r\ncmd: ");
    let mut called = Vec::new();
    while let Ok(what) = overheard.try_recv() {
        called.push(what);
    }
    assert_eq!(called, ["register", "monitor"]);
    emulating.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_finds_the_tnc_as_the_program_before_it_did() {
    let (address, _overheard) = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let (pty, config) = tnc(dir.path());
    let pty_path = config.pty_path.clone();
    let emulating = tokio::spawn(tnc_emu_loop(pty, config, address));

    let (first, _) = read_until(open(&pty_path), "cmd: ").await;
    drop(first);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut second = open(&pty_path);
    std::io::Write::write_all(&mut second, b"ECHO OFF\r").unwrap();
    let (_second, seen) = read_until(second, "cmd: ").await;
    assert_eq!(seen, "ECHO OFFcmd: ");
    emulating.abort();
}

fn established() -> Established {
    Established {
        remote: "W1AW".parse::<station::Id>().unwrap(),
        local: "N7LEM-7".parse::<station::Id>().unwrap(),
        via: Path::DIRECT,
        effective: Effective {
            version: Some(Version::V2_0),
            modulus: None,
            window: 4,
            n1: 256,
            paclen: 256,
            pid: 0xF0,
            compression: false,
        },
        largest_packet: 256,
        link: Link {
            port: "vhf".parse::<port::Name>().unwrap(),
            medium: Medium::Wire,
            bit_rate: 1200,
            largest_frame: 330,
        },
    }
}

async fn host_command(mut terminal: std::fs::File, command: &str) -> (std::fs::File, String) {
    let mut frame = vec![1, 1, u8::try_from(command.len() - 1).unwrap()];
    frame.extend_from_slice(command.as_bytes());
    std::io::Write::write_all(&mut terminal, &frame).unwrap();
    read_until(terminal, "\0").await
}

#[tokio::test(flavor = "multi_thread")]
async fn host_modes_l_reports_what_packetd_says_is_outstanding_on_the_call() {
    let (double, recorder) = urf::packet::double::Double::recording();
    recorder.circuits_as(Some(established()));
    recorder.figures_as(Some(Figures {
        unsent: 3,
        unacknowledged: 2,
        retransmissions: 5,
        ..Figures::default()
    }));
    let address = urf::packet::double::serve_at(double).await;
    let dir = tempfile::tempdir().unwrap();
    let (pty, config) = tnc(dir.path());
    let config = Port { mode: Mode::Wa8ded, ..config };
    let mut terminal = open(&config.pty_path);
    let emulating = tokio::spawn(tnc_emu_loop(pty, config, address));

    std::io::Write::write_all(&mut terminal, b"\x1bJHOST1\r").unwrap();
    let (mut terminal, mut reply) = host_command(terminal, "C W1AW").await;
    assert_eq!(reply, "\x01\0");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !reply.ends_with(" 4\0") {
        assert!(tokio::time::Instant::now() < deadline, "the call is not up; L says {reply:?}");
        (terminal, reply) = host_command(terminal, "L").await;
    }
    assert_eq!(reply, "\x01\x011 0 3 2 5 4\0");
    emulating.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn each_line_typed_to_a_connected_stream_is_sent_and_flushed() {
    let (double, recorder) = urf::packet::double::Double::recording();
    recorder.circuits_as(Some(established()));
    let address = urf::packet::double::serve_at(double).await;
    let dir = tempfile::tempdir().unwrap();
    let (pty, config) = tnc(dir.path());
    let pty_path = config.pty_path.clone();
    let emulating = tokio::spawn(tnc_emu_loop(pty, config, address));

    let (mut terminal, _) = read_until(open(&pty_path), "cmd: ").await;
    std::io::Write::write_all(&mut terminal, b"ECHO OFF\rC W1AW\r").unwrap();
    let (mut terminal, _) = read_until(terminal, "*** CONNECTED to W1AW\r\n").await;
    std::io::Write::write_all(&mut terminal, b"hello\rworld\r").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while recorder.flushes(0).len() < 2 {
        assert!(tokio::time::Instant::now() < deadline, "sent {:?}", recorder.written(0));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(recorder.written(0), [&b"hello\r"[..], b"world\r"]);
    assert_eq!(recorder.flushes(0), [1, 2]);
    emulating.abort();
}
