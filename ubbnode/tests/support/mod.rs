// SPDX-License-Identifier: ISC

//! What every ubbnode process test needs: a child that dies with the
//! test and a config on disk.

use std::path::{Path, PathBuf};

use testkit::{ChildGuard, write_file};

pub fn write_config(dir: &Path, contents: &str) -> PathBuf {
    write_file(dir, "station.kdl", contents)
}

pub fn spawn_ubbnode_with(flags: &[&str], config: &Path) -> ChildGuard {
    let mut args: Vec<&str> = flags.to_vec();
    args.push(config.to_str().expect("a path in UTF-8"));
    testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_ubbnode")),
        &args,
        &config.with_file_name("ubbnode.log"),
        &[("RUST_LOG", "debug")],
    )
}
