// SPDX-License-Identifier: ISC

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

fn cargo_build(arguments: &[&str]) -> PathBuf {
    urf::test_util::cargo::build(Path::new(env!("CARGO_TARGET_TMPDIR")), arguments)
}

pub fn library() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| cargo_build(&["--package", "librax25", "--lib"]))
}

pub fn lsockemud() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        cargo_build(&["--package", "lsockemud", "--bin", "lsockemud"]).join("lsockemud")
    })
}
