// SPDX-License-Identifier: ISC

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use testkit::{ChildGuard, Telnet, write_file};

pub const WITHIN: Duration = Duration::from_secs(20);

pub fn ubbnode() -> &'static Path {
    static UBBNODE: OnceLock<PathBuf> = OnceLock::new();
    UBBNODE
        .get_or_init(|| cargo_build(&["--package", "ubbnode", "--bin", "ubbnode"]).join("ubbnode"))
}

fn userd() {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| cargo_build(&["--package", "userd", "--bin", "userd"]));
}

fn handlers() {
    static BUILT: OnceLock<()> = OnceLock::new();
    BUILT.get_or_init(|| {
        for program in
            ["finger", "ftp", "imap", "nntp", "pop3", "relay", "sftp", "smtp", "ssh", "telnet"]
        {
            cargo_build(&["--package", &format!("urf-{program}"), "--bin", program]);
        }
    });
}

fn term() {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| cargo_build(&["--package", "urf-rf-term", "--bin", "term"]));
}

fn messagesd() {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| cargo_build(&["--package", "messagesd", "--bin", "messagesd"]));
}

fn rfmsgsfwd() {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| cargo_build(&["--package", "rfmsgsfwd", "--bin", "rfmsgsfwd"]));
}

fn chatd() {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| cargo_build(&["--package", "chatd", "--bin", "chatd"]));
}

fn webd() {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| cargo_build(&["--package", "webd", "--bin", "webd"]));
}

pub fn pids(stationd: &ChildGuard, service: &str) -> Vec<i32> {
    let started = format!("/{service}): pid ");
    testkit::process::plain(&stationd.output_so_far())
        .lines()
        .filter_map(|line| line.split_once(&started)?.1.split_whitespace().next()?.parse().ok())
        .collect()
}

pub fn kill(pid: i32) -> Result<(), String> {
    let pid = rustix::process::Pid::from_raw(pid).ok_or("a pid of 0")?;
    rustix::process::kill_process(pid, rustix::process::Signal::KILL)
        .map_err(|e| format!("killing {pid:?}: {e}"))
}

pub fn cargo_build(arguments: &[&str]) -> PathBuf {
    testkit_cargo::build(Path::new(env!("CARGO_TARGET_TMPDIR")), arguments)
}

pub fn station(storage: &Path) -> String {
    format!(
        "station {{\n    id \"N7LEM\"\n    storage \"{}\"\n    password_hash {{\n        memory_kib 8\n        passes 1\n        lanes 1\n    }}\n}}\n",
        storage.display()
    )
}

pub const UP: &str = "stationd daemon up";

pub const DEBUG: &[(&str, &str)] = &[("RUST_LOG", "debug")];

pub fn spawn_stationd(config: &Path, flags: &[&str], env: &[(&str, &str)]) -> ChildGuard {
    ubbnode();
    userd();
    handlers();
    term();
    messagesd();
    rfmsgsfwd();
    chatd();
    webd();
    let mut args = flags.to_vec();
    args.push(config.to_str().expect("a path in UTF-8"));
    testkit::process::spawn_publishing(
        Path::new(env!("CARGO_BIN_EXE_stationd")),
        &args,
        &config.with_extension("log"),
        env,
    )
}

pub fn stationd_up(dir: &Path, config: &str, env: &[(&str, &str)]) -> ChildGuard {
    let mut child = spawn_stationd(&write_file(dir, "stationd.kdl", config), &[], env);
    child.comes_up(UP);
    child
}

pub fn add_sysop(data_dir: &Path, call: &str, password: &str) {
    std::fs::create_dir_all(data_dir).expect("the data directory");
    let store = userd::identity::store::Handle::open(&data_dir.join("identity.db"))
        .expect("open the identity database");
    userd::identity::add_sysop(
        &store,
        &mut rand::rng(),
        &userd::test_util::password_hash(),
        &urf::types::station::testing::who(call),
        password,
    )
    .expect("write the row");
}

pub fn login(port: u16, call: &str, node: &str) -> Result<Telnet, String> {
    let mut telnet = Telnet::connect(port, WITHIN);
    telnet.hears("user: ")?;
    telnet.say(call);
    telnet.hears(&format!("{node} > "))?;
    Ok(telnet)
}

pub fn against(child: &ChildGuard, scenario: impl FnOnce() -> Result<(), String>) {
    if let Err(what) = scenario() {
        panic!("{what}\n--- stationd ---\n{}", child.output_so_far());
    }
}
