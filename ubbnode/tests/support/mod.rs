// SPDX-License-Identifier: ISC

//! What every noded process test needs: a child that dies with the
//! test, a config on disk, free ports, and a patient connect.

#![allow(dead_code, unused_imports)]

use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub use testkit::{ChildGuard, connect, free_ports, write_file};

pub fn password_hash() -> urf::identity::Params {
    urf::identity::Params::new(8, 1, 1, None).unwrap()
}

pub fn station(storage: &Path) -> String {
    format!(
        "station {{\n    id \"N7LEM\"\n    storage \"{}\"\n    password_hash {{\n        memory_kib 8\n        passes 1\n        lanes 1\n    }}\n}}\n",
        storage.display()
    )
}

pub fn station_in_memory() -> String {
    station(Path::new(":memory:"))
}

pub fn scratch_dir() -> tempfile::TempDir {
    let shm = Path::new("/dev/shm");
    if shm.is_dir() { tempfile::tempdir_in(shm) } else { tempfile::tempdir() }.unwrap()
}

pub fn write_config(dir: &Path, contents: &str) -> PathBuf {
    write_file(dir, "noded.kdl", contents)
}

pub fn spawn_noded(config: &Path) -> ChildGuard {
    spawn_noded_with(&[], config)
}

pub fn spawn_noded_with(flags: &[&str], config: &Path) -> ChildGuard {
    spawn_binary(Path::new(env!("CARGO_BIN_EXE_ubbnode")), flags, config)
}

pub fn spawn_usrv(config: &Path) -> ChildGuard {
    spawn_binary(sessiond(), &[], config)
}

pub fn sessiond() -> &'static Path {
    static SESSIOND: OnceLock<PathBuf> = OnceLock::new();
    SESSIOND.get_or_init(|| {
        let profile =
            Path::new(env!("CARGO_BIN_EXE_ubbnode")).parent().expect("a profile directory");
        escargot::CargoBuild::new()
            .package("sessiond")
            .bin("sessiond")
            .current_release()
            .target_dir(profile.parent().expect("a target directory"))
            .run()
            .expect("sessiond builds")
            .path()
            .to_owned()
    })
}

fn spawn_binary(binary: &Path, flags: &[&str], config: &Path) -> ChildGuard {
    let mut args: Vec<&str> = flags.to_vec();
    let path = config.to_str().expect("a path in UTF-8");
    args.push(path);
    let name = binary.file_name().expect("a binary").to_string_lossy();
    testkit::process::spawn_with(
        binary,
        &args,
        &config.with_file_name(format!("{name}.log")),
        &[("RUST_LOG", "debug")],
    )
}

/// Read whatever the server sends first, up to `timeout`.
pub fn read_greeting(stream: &mut TcpStream, timeout: Duration) -> Vec<u8> {
    stream.set_read_timeout(Some(timeout)).unwrap();
    let mut buf = [0u8; 1024];
    let n = stream.read(&mut buf).expect("read greeting");
    buf[..n].to_vec()
}

pub fn against(children: Vec<ChildGuard>, scenario: impl FnOnce() -> Result<(), String>) {
    let outcome = scenario();
    let mut logs = String::new();
    let mut failed = None;
    for child in children {
        child.sigterm();
        let name = child.name().to_owned();
        let output = child.wait_exit(Duration::from_secs(10));
        let _ = write!(
            logs,
            "--- {name} ---\n{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        if !output.status.success() && failed.is_none() {
            failed = Some(output.status);
        }
    }
    if let Err(what) = outcome {
        panic!("{what}\n{logs}");
    }
    assert!(failed.is_none(), "exit status: {failed:?}\n{logs}");
}

pub fn expect(stream: &mut TcpStream, needle: &str, timeout: Duration) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let text = strip_telnet(&bytes);
        if text.contains(needle) {
            return Ok(text);
        }
        if Instant::now() >= deadline {
            return Err(format!("no {needle:?} within {timeout:?}; got: {text:?}"));
        }
        stream.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
        match stream.read(&mut chunk) {
            Ok(0) => return Err(format!("closed before {needle:?}; got: {text:?}")),
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => return Err(format!("read: {e}")),
        }
    }
}

pub fn strip_telnet(bytes: &[u8]) -> String {
    String::from_utf8_lossy(&testkit::strip_telnet(bytes)).into_owned()
}

pub fn say(stream: &mut TcpStream, line: &str) {
    stream.write_all(format!("{line}\r\n").as_bytes()).unwrap();
}

pub fn login(port: u16, call: &str) -> Result<TcpStream, String> {
    let mut telnet = connect(port, Duration::from_secs(10));
    expect(&mut telnet, "user: ", Duration::from_secs(5))?;
    say(&mut telnet, call);
    expect(&mut telnet, "N7LEM > ", Duration::from_secs(5))?;
    Ok(telnet)
}

pub struct Daemon {
    pub child: ChildGuard,
    pub socket: PathBuf,
}

impl Daemon {
    pub fn start(dir: &Path) -> Self {
        let home = dir.join("usrv");
        std::fs::create_dir_all(&home).unwrap();
        let socket = dir.join("usrv.sock");
        let config = write_file(
            &home,
            "usrv.kdl",
            &format!(
                "station {{\n    id \"N7LEM\"\n    storage \"{}\"\n}}\nsessions {{\n    address unix \"{}\"\n}}\n",
                dir.join("data").display(),
                socket.display()
            ),
        );
        Self { child: spawn_usrv(&config), socket }
    }

    pub fn section(&self) -> String {
        format!("daemon {{\n    address unix \"{}\"\n}}\n", self.socket.display())
    }
}

/// Put a sysop in the identity database the way an operator does
/// before a station's first start, with the password its own row
/// holds rather than a secret the configuration names.
pub fn add_sysop(data_dir: &Path, call: &str, password: &str) {
    let operator = urf::types::station::Callsign::of(call).expect("a callsign");
    std::fs::create_dir_all(data_dir).expect("the data directory");
    let store = urf::identity::store::Handle::open(&data_dir.join("identity.db"))
        .expect("open the identity database");
    urf::identity::add_sysop(
        &store,
        &mut rand::thread_rng(),
        &password_hash(),
        &operator,
        password,
    )
    .expect("write the row");
}
