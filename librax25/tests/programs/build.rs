// SPDX-License-Identifier: ISC

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

fn profile() -> PathBuf {
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).parent().expect("a target directory");
    let me = std::env::current_exe().expect("the test binary");
    let profile = me.ancestors().find(|directory| directory.parent() == Some(target));
    profile.expect("the test binary under the target directory").to_owned()
}

fn cargo_build(profile: &Path, arguments: &[&str]) {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut build = Command::new(cargo);
    build.arg("build").args(arguments).arg("--target-dir");
    build.arg(profile.parent().expect("a target directory"));
    if let Some(named) = profile.file_name().filter(|named| *named != "debug") {
        build.arg("--profile").arg(named);
    }
    let output = build.output().expect("cargo runs");
    assert!(
        output.status.success(),
        "cargo build {arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

pub fn library() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        let profile = profile();
        cargo_build(&profile, &["--package", "librax25", "--lib"]);
        profile
    })
}

pub fn lsockemud() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        let profile = profile();
        cargo_build(&profile, &["--package", "lsockemud", "--bin", "lsockemud"]);
        profile.join("lsockemud")
    })
}
