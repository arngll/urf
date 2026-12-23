// SPDX-License-Identifier: ISC

//! The directory where a test's processes write their logs, and paths
//! under it.

use std::path::{Path, PathBuf};

/// The directory where a test's processes write their logs.
///
/// It is removed when the test ends, unless `PACKETD_TEST_LOGS` names a
/// directory to keep the logs under.  Keeping them lets a person read a
/// whole run after a failure that the tail of the log did not explain.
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
    /// The directory's path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the logs outlive the test.
    pub fn kept(&self) -> bool {
        self.removed_with.is_none()
    }
}

/// Create the log directory for this test, which is kept if
/// `PACKETD_TEST_LOGS` is set and removed with the test otherwise.
pub fn log_dir() -> LogDir {
    if let Some(under) = std::env::var_os("PACKETD_TEST_LOGS") {
        let path = tempfile::Builder::new().prefix("packetd-").tempdir_in(under).unwrap().keep();
        eprintln!("logs kept under {}", path.display());
        LogDir { path, removed_with: None }
    } else {
        let dir = tempfile::tempdir().unwrap();
        LogDir { path: dir.path().to_owned(), removed_with: Some(dir) }
    }
}

/// A unix socket path under `dir`, checked against the length that a
/// socket address can hold.
///
/// `sun_path` is 108 bytes.  A test that binds a socket in its log
/// directory works from a temporary directory, but fails if
/// `PACKETD_TEST_LOGS` names a deeply nested one: the bind fails, the
/// daemon never answers, and the test times out without saying why.  This
/// function panics with the reason instead.
pub fn socket_at(dir: &Path, name: &str) -> PathBuf {
    addressable(dir.join(name))
}

pub(crate) fn socket_beside(log: &Path) -> PathBuf {
    addressable(log.with_extension("sock"))
}

fn addressable(path: PathBuf) -> PathBuf {
    const SUN_PATH: usize = 108;
    assert!(
        path.as_os_str().len() < SUN_PATH,
        "{} is {} bytes and a socket address holds {}; \
         PACKETD_TEST_LOGS names somewhere too deep",
        path.display(),
        path.as_os_str().len(),
        SUN_PATH - 1
    );
    path
}
