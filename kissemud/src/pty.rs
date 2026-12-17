// SPDX-License-Identifier: ISC

//! PTY management for TNC emulator.
//!
//! Portable across Unix platforms (Linux, FreeBSD).  Non-Unix
//! platforms get a stub returning `Unsupported`.

use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

/// PTY configuration.
#[derive(Debug, Clone)]
pub struct PtyConfig {
    /// Path where the slave PTY symlink should be created.
    pub symlink_path: std::path::PathBuf,
}

/// Open a PTY master and create a symlink to the slave device.
///
/// Returns the master `OwnedFd` handle. The slave path is symlinked to
/// `config.symlink_path` so external software can open it.
#[cfg(unix)]
pub fn open_pty(config: &PtyConfig) -> std::io::Result<OwnedFd> {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};

    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
    grantpt(&master)?;
    unlockpt(&master)?;

    let mut raw = tcgetattr(&master)?;
    raw.make_raw();
    tcsetattr(&master, OptionalActions::Now, &raw)?;

    // Set non-blocking.
    fcntl_setfl(&master, fcntl_getfl(&master)? | OFlags::NONBLOCK)?;

    // Get slave path and create symlink.
    let slave_path = PathBuf::from(OsString::from_vec(ptsname(&master, Vec::new())?.into_bytes()));

    let _ = std::fs::remove_file(&config.symlink_path);
    std::os::unix::fs::symlink(&slave_path, &config.symlink_path)?;
    tracing::info!("TNC PTY: {} -> {}", config.symlink_path.display(), slave_path.display());

    Ok(master)
}

/// Stub for non-Unix platforms.
#[cfg(not(unix))]
pub fn open_pty(_config: &PtyConfig) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "PTY emulation requires a Unix platform",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_tnc_says_is_not_read_back_as_if_the_program_typed_it() {
        let link = std::env::temp_dir().join(format!("utncemud-pty-{}", std::process::id()));
        let master = open_pty(&PtyConfig { symlink_path: link.clone() }).unwrap();
        rustix::io::write(&master, b"cmd: ").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let mut buf = [0u8; 16];
        assert_eq!(rustix::io::read(&master, &mut buf), Err(rustix::io::Errno::AGAIN));
        let _ = std::fs::remove_file(link);
    }
}
