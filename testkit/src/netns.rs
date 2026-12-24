// SPDX-License-Identifier: ISC

use std::process::Command;

const INSIDE: &str = "URF_IN_USER_NETNS";

pub fn inside(test: &str) -> bool {
    if std::env::var_os(INSIDE).is_some() {
        return true;
    }
    let me = std::env::current_exe().expect("the test binary");
    let status = Command::new("unshare")
        .args(["--user", "--map-root-user", "--net", "--"])
        .arg(me)
        .args([test, "--exact", "--include-ignored", "--nocapture"])
        .env(INSIDE, "1")
        .status()
        .expect("unshare runs");
    assert!(status.success(), "{test} in a user and network namespace: {status}");
    false
}

#[cfg(test)]
mod tests;
