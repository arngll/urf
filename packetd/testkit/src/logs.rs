// SPDX-License-Identifier: MIT

//! Where a test's processes log, and paths under it.

use std::path::{Path, PathBuf};

/// Where a test's processes log: gone with the test, unless
/// `UKZA_TEST_LOGS` names a directory to keep the logs under, for
/// reading a whole run after a failure the tail did not explain.
pub struct LogDir {
    path: PathBuf,
    removed_with: Option<tempfile::TempDir>,
}

impl std::ops::Deref for LogDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl LogDir {
    /// Where it is.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the logs outlive the test.
    pub fn kept(&self) -> bool {
        self.removed_with.is_none()
    }
}

/// The log directory for this test: kept if `UKZA_TEST_LOGS` says so,
/// gone with the test otherwise.
pub fn log_dir() -> LogDir {
    match std::env::var_os("UKZA_TEST_LOGS") {
        Some(under) => {
            let path = tempfile::Builder::new()
                .prefix("ukza-")
                .tempdir_in(under)
                .unwrap()
                .keep();
            eprintln!("logs kept under {}", path.display());
            LogDir {
                path,
                removed_with: None,
            }
        }
        None => {
            let dir = tempfile::tempdir().unwrap();
            LogDir {
                path: dir.path().to_owned(),
                removed_with: Some(dir),
            }
        }
    }
}

/// A unix socket path under `dir`, checked against what a socket
/// address can hold.
///
/// `sun_path` is 108 bytes.  A test that binds a socket in its log
/// directory works from a temporary directory and stops working the
/// moment `UKZA_TEST_LOGS` names a deep one: the bind fails, the
/// daemon never answers, and the test times out saying nothing about
/// why.  Said here instead.
pub fn socket_at(dir: &Path, name: &str) -> PathBuf {
    const SUN_PATH: usize = 108;
    let path = dir.join(name);
    assert!(
        path.as_os_str().len() < SUN_PATH,
        "{} is {} bytes and a socket address holds {}; \
         UKZA_TEST_LOGS names somewhere too deep",
        path.display(),
        path.as_os_str().len(),
        SUN_PATH - 1
    );
    path
}
