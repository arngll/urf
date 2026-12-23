// SPDX-License-Identifier: ISC

use std::io::Read;

use urf::types::station;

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

fn tnc(dir: &std::path::Path) -> (OwnedFd, Port) {
    let pty_path = dir.join("tnc0");
    let master = open_pty(&PtyConfig { symlink_path: pty_path.clone() }).unwrap();
    let port = Port {
        enabled: true,
        pty_path,
        streams: Streams::default(),
        id: station::Id::try_from("N7LEM-7").unwrap(),
        port: "vhf".into(),
        mode: Mode::Tnc2,
    };
    (master, port)
}

fn open(pty_path: &std::path::Path) -> std::fs::File {
    std::fs::OpenOptions::new().read(true).write(true).open(pty_path).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn three_ctrl_c_with_a_pause_on_each_side_leave_transparent_mode() {
    let (address, _overheard) = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let (master, config) = tnc(dir.path());
    let pty_path = config.pty_path.clone();
    let emulating = tokio::spawn(tnc_emu_loop(master, config, address));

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
    let (master, config) = tnc(dir.path());
    let pty_path = config.pty_path.clone();
    let emulating = tokio::spawn(tnc_emu_loop(master, config, address));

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
