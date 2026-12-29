// SPDX-License-Identifier: ISC

use std::path::Path;
use std::time::Duration;

use testkit::packetd::Bins;
use testkit::{ChildGuard, Telnet, write_file};

pub const WITHIN: Duration = Duration::from_secs(20);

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

pub fn station(storage: &Path) -> String {
    format!(
        "station {{\n    id \"N7LEM\"\n    storage \"{}\"\n    sockets \"{}\"\n    password_hash {{\n        memory_kib 8\n        passes 1\n        lanes 1\n    }}\n}}\n",
        storage.display(),
        storage.with_file_name("sockets").display()
    )
}

pub fn in_memory(dir: &Path) -> String {
    format!(
        "station {{\n    id \"N7LEM\"\n    storage \":memory:\"\n    sockets \"{}\"\n}}\n",
        dir.join("sockets").display()
    )
}

pub const UP: &str = "stationd daemon up";

pub const DEBUG: &[(&str, &str)] = &[("RUST_LOG", "debug")];

pub fn spawn_stationd(config: &Path, flags: &[&str], env: &[(&str, &str)]) -> ChildGuard {
    spawn_stationd_at(&Bins::from_env().bin("stationd"), config, flags, env)
}

pub fn spawn_stationd_at(
    stationd: &Path,
    config: &Path,
    flags: &[&str],
    env: &[(&str, &str)],
) -> ChildGuard {
    let mut args = flags.to_vec();
    args.push(config.to_str().expect("a path in UTF-8"));
    testkit::process::spawn_publishing(stationd, &args, &config.with_extension("log"), env)
}

pub fn stationd_up(dir: &Path, config: &str, env: &[(&str, &str)]) -> ChildGuard {
    let mut child = spawn_stationd(&write_file(dir, "stationd.kdl", config), &[], env);
    child.comes_up(UP);
    child
}

fn identities(data_dir: &Path) -> userd::identity::store::Handle {
    std::fs::create_dir_all(data_dir).expect("the data directory");
    userd::identity::store::Handle::open(&data_dir.join("identity.db"))
        .expect("open the identity database")
}

pub fn add_sysop(data_dir: &Path, call: &str, password: &str) {
    userd::identity::add_sysop(
        &identities(data_dir),
        &mut rand::rng(),
        &userd::test_util::password_hash(),
        &urf::station::testing::who(call),
        password,
    )
    .expect("write the row");
}

pub fn add_user(data_dir: &Path, call: &str, password: &str) {
    let operator = urf::station::testing::who(call);
    let credentials = userd::identity::Credentials::new(
        &mut rand::rng(),
        &userd::test_util::password_hash(),
        &operator,
        password,
    )
    .expect("hash the password");
    identities(data_dir)
        .update(&operator, move |record| record.set(credentials))
        .expect("write the row");
}

pub fn login(port: u16, call: &str, node: &str) -> Result<Telnet, String> {
    let mut telnet = Telnet::connect(port, WITHIN);
    telnet.hears("user: ")?;
    telnet.say(call);
    telnet.hears(&format!("{node} > "))?;
    Ok(telnet)
}

pub fn with_a_password(port: u16, call: &str, password: &str) -> Result<Telnet, String> {
    let mut telnet = Telnet::connect(port, WITHIN);
    telnet.hears("user: ")?;
    telnet.say(call);
    telnet.hears("password: ")?;
    telnet.say(password);
    Ok(telnet)
}

pub fn against(child: &ChildGuard, scenario: impl FnOnce() -> Result<(), String>) {
    if let Err(what) = scenario() {
        panic!("{what}\n--- stationd ---\n{}", child.output_so_far());
    }
}
