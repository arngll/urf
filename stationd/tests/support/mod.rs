// SPDX-License-Identifier: ISC

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use testkit::{ChildGuard, connect, write_file};

pub mod build;

pub const WITHIN: Duration = Duration::from_secs(20);

pub fn ubbnode() -> &'static Path {
    static UBBNODE: OnceLock<PathBuf> = OnceLock::new();
    UBBNODE.get_or_init(|| {
        let profile =
            Path::new(env!("CARGO_BIN_EXE_stationd")).parent().expect("a profile directory");
        escargot::CargoBuild::new()
            .package("ubbnode")
            .bin("ubbnode")
            .target_dir(profile.parent().expect("a target directory"))
            .run()
            .expect("ubbnode builds")
            .path()
            .to_owned()
    })
}

pub fn station(storage: &Path) -> String {
    format!(
        "station {{\n    id \"N7LEM\"\n    storage \"{}\"\n    password_hash {{\n        memory_kib 8\n        passes 1\n        lanes 1\n    }}\n}}\n",
        storage.display()
    )
}

pub fn spawn_stationd(dir: &Path, config: &str) -> ChildGuard {
    ubbnode();
    let config = write_file(dir, "stationd.kdl", config);
    let child = testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_stationd")),
        &[config.to_str().expect("a path in UTF-8")],
        &dir.join("stationd.log"),
        &[("RUST_LOG", "debug")],
    );
    child.says("stationd daemon up", WITHIN);
    child
}

pub fn add_sysop(data_dir: &Path, call: &str, password: &str) {
    let operator = urf::types::station::Callsign::of(call).expect("a callsign");
    std::fs::create_dir_all(data_dir).expect("the data directory");
    let store = urf::identity::store::Handle::open(&data_dir.join("identity.db"))
        .expect("open the identity database");
    let hash = urf::identity::Params::new(8, 1, 1, None).unwrap();
    urf::identity::add_sysop(&store, &mut rand::rng(), &hash, &operator, password)
        .expect("write the row");
}

pub fn expect(stream: &mut TcpStream, needle: &str, timeout: Duration) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let text = String::from_utf8_lossy(&testkit::strip_telnet(&bytes)).into_owned();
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

pub fn say(stream: &mut TcpStream, line: &str) {
    stream.write_all(format!("{line}\r\n").as_bytes()).unwrap();
}

pub fn login(port: u16, call: &str) -> Result<TcpStream, String> {
    let mut telnet = connect(port, WITHIN);
    expect(&mut telnet, "user: ", WITHIN)?;
    say(&mut telnet, call);
    expect(&mut telnet, "N7LEM > ", WITHIN)?;
    Ok(telnet)
}

pub fn against(child: &ChildGuard, scenario: impl FnOnce() -> Result<(), String>) {
    if let Err(what) = scenario() {
        panic!("{what}\n--- stationd ---\n{}", child.output_so_far());
    }
}
