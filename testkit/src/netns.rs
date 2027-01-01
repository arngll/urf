// SPDX-License-Identifier: ISC

use std::process::Command;

const INSIDE: &str = "URF_IN_USER_NETNS";

pub fn inside() -> bool {
    if std::env::var_os(INSIDE).is_some() {
        return true;
    }
    let mut own_network = own_network();
    own_network.env(INSIDE, "1");
    if let Err(why) = run_again(&running_test(), own_network) {
        panic!("with a network of its own: {why}");
    }
    false
}

#[cfg(target_os = "linux")]
fn own_network() -> Command {
    let mut unshare = Command::new("unshare");
    unshare.args(["--user", "--map-root-user", "--net", "--"]);
    unshare
}

#[cfg(target_os = "freebsd")]
fn own_network() -> Command {
    let mut jail = Command::new("jail");
    jail.args(["-c", "path=/", "vnet", "command=/usr/bin/env"]);
    jail
}

#[cfg(any(target_os = "dragonfly", target_os = "illumos", target_os = "netbsd"))]
fn own_network() -> Command {
    panic!(
        "this system gives no process a network of its own; set {INSIDE}=1 and run one test at a time \
         on a machine whose network the tests may change"
    )
}

#[cfg(target_os = "openbsd")]
fn own_network() -> Command {
    const IN_A_ROUTING_DOMAIN: &str = "ifconfig lo9 destroy 2>/dev/null; ifconfig lo9 create rdomain 9 && exec route -T 9 exec \"$@\"";
    let mut route = Command::new("sh");
    route.args(["-c", IN_A_ROUTING_DOMAIN, "sh"]);
    route
}

fn running_test() -> String {
    let thread = std::thread::current();
    thread.name().expect("a test runs on a thread that has its name").to_owned()
}

fn run_again(test: &str, mut under: Command) -> Result<(), String> {
    let me = std::env::current_exe().expect("the test binary");
    let only = [test, "--exact", "--include-ignored"];
    let listed = Command::new(&me)
        .args(only)
        .args(["--list", "--format", "terse"])
        .output()
        .expect("the test binary runs");
    if listed.stdout != format!("{test}: test\n").as_bytes() {
        return Err(format!("the test binary lists no test named {test}"));
    }
    let status = under
        .arg(me)
        .args(only)
        .arg("--nocapture")
        .status()
        .map_err(|e| format!("cannot run {}: {e}", under.get_program().display()))?;
    if status.success() { Ok(()) } else { Err(format!("{test}: {status}")) }
}

#[cfg(test)]
mod tests;
