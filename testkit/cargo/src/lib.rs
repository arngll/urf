// SPDX-License-Identifier: ISC

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn build(target_tmpdir: &Path, arguments: &[&str]) -> PathBuf {
    let target = target_tmpdir.parent().expect("a target directory");
    let binary = std::env::current_exe().expect("the test binary");
    let profile = profile(target, &binary).expect("the test binary under the target directory");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    run(&cargo, target, profile, arguments);
    profile.to_owned()
}

fn run(cargo: &OsStr, target: &Path, profile: &Path, arguments: &[&str]) {
    let mut build = Command::new(cargo);
    build.arg("build").args(arguments).arg("--target-dir").arg(target);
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

fn profile<'a>(target: &Path, binary: &'a Path) -> Option<&'a Path> {
    binary.ancestors().find(|directory| directory.parent() == Some(target))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::sync::mpsc;
    use std::time::Duration;

    use super::{profile, run};

    const WITHIN: Duration = Duration::from_secs(20);

    #[test]
    fn a_test_binary_is_in_the_profile_directory_under_the_target_directory() {
        let target = Path::new("/w/target");
        let debug = Path::new("/w/target/debug/deps/programs-0f1e2d3c4b5a6978");
        assert_eq!(profile(target, debug), Some(Path::new("/w/target/debug")));
        let release = Path::new("/w/target/release/deps/programs-0f1e2d3c4b5a6978");
        assert_eq!(profile(target, release), Some(Path::new("/w/target/release")));
        assert_eq!(profile(target, Path::new("/elsewhere/debug/deps/programs")), None);
    }

    #[test]
    fn a_build_that_says_more_than_a_pipe_holds_on_stderr_still_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let cargo = dir.path().join("cargo");
        std::fs::write(&cargo, "#!/bin/sh\nhead -c 1048576 /dev/zero >&2\n").unwrap();
        std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
        let target = dir.path().to_owned();
        let (done, finished) = mpsc::channel();
        std::thread::spawn(move || {
            run(cargo.as_os_str(), &target, &target.join("debug"), &["--package", "ubbnode"]);
            let _ = done.send(());
        });
        finished.recv_timeout(WITHIN).expect("the build finishes");
    }
}
