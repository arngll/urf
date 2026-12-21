// SPDX-License-Identifier: ISC

use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy)]
pub enum Artifact<'a> {
    Bin(&'a str),
    Example(&'a str),
}

pub fn built(package: &str, artifact: Artifact<'_>) -> PathBuf {
    let profile = Path::new(env!("CARGO_BIN_EXE_stationd")).parent().expect("a profile directory");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    cargo_build(Path::new(&cargo), profile, package, artifact)
}

pub fn cargo_build(cargo: &Path, profile: &Path, package: &str, artifact: Artifact<'_>) -> PathBuf {
    let (kind, name, path) = match artifact {
        Artifact::Bin(name) => ("--bin", name, profile.join(name)),
        Artifact::Example(name) => ("--example", name, profile.join("examples").join(name)),
    };
    let mut build = Command::new(cargo);
    build.args(["build", "--package", package, kind, name, "--target-dir"]);
    build.arg(profile.parent().expect("a target directory"));
    if let Some(named) = profile.file_name().filter(|named| *named != "debug") {
        build.arg("--profile").arg(named);
    }
    let output = build.output().expect("cargo runs");
    assert!(
        output.status.success(),
        "cargo build {package} {name}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    path
}
