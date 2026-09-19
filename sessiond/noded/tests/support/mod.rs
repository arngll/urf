// SPDX-License-Identifier: MIT

//! What every noded process test needs: a child that dies with the
//! test, a config on disk, free ports, and a patient connect.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A spawned child that is killed on drop, so a failing assertion
/// never leaks a live process.
pub struct ChildGuard {
    child: Option<Child>,
    told: std::sync::Arc<std::sync::Mutex<String>>,
    said: std::sync::Arc<std::sync::Mutex<String>>,
}

impl ChildGuard {
    pub fn id(&self) -> u32 {
        self.child.as_ref().expect("child present").id()
    }

    pub fn bound(&self, service: &str, timeout: Duration) -> std::net::SocketAddr {
        let deadline = Instant::now() + timeout;
        loop {
            let said = self.told.lock().unwrap_or_else(|e| e.into_inner()).clone()
                + &self.said.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(address) = said
                .lines()
                .filter(|line| {
                    let line = line.to_ascii_lowercase();
                    line.split_once("listening")
                        .is_some_and(|(named, _)| named.contains(&service.to_ascii_lowercase()))
                })
                .filter_map(|line| line.split(" on ").nth(1))
                .map(|rest| rest.split_whitespace().next().unwrap_or(rest))
                .filter_map(|token| token.parse::<std::net::SocketAddr>().ok())
                .next_back()
            {
                return address;
            }
            assert!(
                Instant::now() < deadline,
                "{service} did not say what it bound within {timeout:?}; it said: {said}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Wait for exit, collecting output; kills the child on timeout.
    pub fn wait_exit(mut self, timeout: Duration) -> std::process::Output {
        let mut child = self.child.take().expect("child present");
        let deadline = Instant::now() + timeout;
        let read = |collected: &std::sync::Mutex<String>| {
            collected.lock().unwrap_or_else(|e| e.into_inner()).clone()
        };
        loop {
            match child.try_wait().expect("try_wait") {
                Some(status) => {
                    std::thread::sleep(Duration::from_millis(50));
                    return std::process::Output {
                        status,
                        stdout: read(&self.told).into_bytes(),
                        stderr: read(&self.said).into_bytes(),
                    };
                }
                None if Instant::now() >= deadline => {
                    child.kill().ok();
                    child.wait().ok();
                    panic!(
                        "process did not exit within {timeout:?}; stdout: {} stderr: {}",
                        read(&self.told),
                        read(&self.said)
                    );
                }
                None => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            child.kill().ok();
            child.wait().ok();
        }
    }
}

pub fn write_config(dir: &std::path::Path, contents: &str) -> std::path::PathBuf {
    let path = dir.join("noded.kdl");
    std::fs::File::create(&path).unwrap().write_all(contents.as_bytes()).unwrap();
    path
}

pub fn spawn_noded(config: &std::path::Path) -> ChildGuard {
    spawn_noded_with(&[], config)
}

pub fn spawn_noded_with(flags: &[&str], config: &std::path::Path) -> ChildGuard {
    guarding(
        Command::new(env!("CARGO_BIN_EXE_noded"))
            .args(flags)
            .arg(config)
            .env("RUST_LOG", "debug")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn noded"),
    )
}

fn guarding(mut child: Child) -> ChildGuard {
    let told = collecting(child.stdout.take().expect("stdout is piped"));
    let said = collecting(child.stderr.take().expect("stderr is piped"));
    ChildGuard { child: Some(child), told, said }
}

fn collecting(mut pipe: impl Read + Send + 'static) -> std::sync::Arc<std::sync::Mutex<String>> {
    let collected = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let heard = std::sync::Arc::clone(&collected);
    std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        while let Ok(n) = pipe.read(&mut chunk) {
            if n == 0 {
                return;
            }
            heard
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push_str(&String::from_utf8_lossy(&chunk[..n]));
        }
    });
    collected
}

pub fn sigterm(child: &ChildGuard) {
    let status =
        Command::new("kill").args(["-TERM", &child.id().to_string()]).status().expect("run kill");
    assert!(status.success(), "kill -TERM failed");
}

/// Ask the kernel for `N` distinct free ports.
///
/// All listeners are held simultaneously so the returned ports are
/// pairwise distinct; they are released just before the server binds
/// them, which is the standard loopback-test idiom.
pub fn free_ports<const N: usize>() -> [u16; N] {
    let listeners: Vec<TcpListener> =
        (0..N).map(|_| TcpListener::bind("127.0.0.1:0").unwrap()).collect();
    let mut ports = [0u16; N];
    for (port, listener) in ports.iter_mut().zip(&listeners) {
        *port = listener.local_addr().unwrap().port();
    }
    ports
}

/// Connect to `port`, retrying until the server is up.
pub fn connect(port: u16, timeout: Duration) -> TcpStream {
    let deadline = Instant::now() + timeout;
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(stream) => return stream,
            Err(e) if Instant::now() >= deadline => {
                panic!("no listener on port {port} within {timeout:?}: {e}")
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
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
        sigterm(&child);
        let output = child.wait_exit(Duration::from_secs(10));
        logs.push_str(&format!(
            "--- {} ---\n{}{}",
            child_name(&output),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
        if !output.status.success() && failed.is_none() {
            failed = Some(output.status);
        }
    }
    if let Err(what) = outcome {
        panic!("{what}\n{logs}");
    }
    assert!(failed.is_none(), "exit status: {failed:?}\n{logs}");
}

fn child_name(output: &std::process::Output) -> &'static str {
    let stdout = String::from_utf8_lossy(&output.stdout);
    if stdout.contains("usrv daemon") { "usrv" } else { "noded" }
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
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0xFF {
            i += match bytes.get(i + 1) {
                Some(0xFB..=0xFE) => 3,
                Some(_) => 2,
                None => 1,
            };
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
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

pub fn spawn_usrv(config: &std::path::Path) -> ChildGuard {
    let usrv = std::path::Path::new(env!("CARGO_BIN_EXE_noded")).with_file_name("usrv");
    guarding(
        Command::new(&usrv)
            .arg(config)
            .env("RUST_LOG", "debug")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| panic!("spawn {}: {e}", usrv.display())),
    )
}

pub struct Daemon {
    pub child: ChildGuard,
    pub socket: std::path::PathBuf,
}

impl Daemon {
    pub fn start(dir: &std::path::Path) -> Self {
        let home = dir.join("usrv");
        std::fs::create_dir_all(&home).unwrap();
        let socket = dir.join("usrv.sock");
        let config = write_config(
            &home,
            &format!(
                "station {{\n    callsign \"N7LEM\"\n    storage \"{}\"\n}}\nsessions {{\n    address unix \"{}\"\n}}\n",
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
pub fn add_sysop(data_dir: &std::path::Path, call: &str, password: &str) {
    use usrv::identity::Flags;
    let operator = usrv::types::station::Callsign::of(call).expect("a callsign");
    std::fs::create_dir_all(data_dir).expect("the data directory");
    let store = usrv::identity::store::Handle::open(&data_dir.join("identity.db"))
        .expect("open the identity database");
    let hash = usrv::identity::local::hash_password(password).expect("hash the password");
    let registration = usrv::types::crypto::srp::register(call.as_bytes(), password.as_bytes());
    store
        .update(&operator, move |record| {
            record.password_hash = hash;
            record.srp_salt = registration.salt;
            record.srp_verifier = registration.verifier;
            record.flags.insert(Flags::HAS_PASSWORD | Flags::HAS_SRP);
        })
        .expect("write the row");
    store.grant(&operator, usrv::identity::Role::Sysop).expect("grant the role");
}
