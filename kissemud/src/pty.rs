// SPDX-License-Identifier: MIT

//! PTY management for TNC emulator.
//!
//! Portable across Unix platforms (Linux, FreeBSD, OpenBSD,
//! DragonFly).  Non-Unix platforms get a stub returning
//! `Unsupported`.

/// PTY configuration.
#[derive(Debug, Clone)]
pub struct PtyConfig {
    /// Path where the slave PTY symlink should be created.
    pub symlink_path: std::path::PathBuf,
}

/// Open a PTY master and create a symlink to the slave device.
///
/// Returns the master `PtyMaster` handle. The slave path is symlinked to
/// `config.symlink_path` so external software can open it.
#[cfg(unix)]
pub fn open_pty(config: &PtyConfig) -> std::io::Result<nix::pty::PtyMaster> {
    use nix::fcntl::{FcntlArg, OFlag, fcntl};
    use nix::pty::{grantpt, posix_openpt, unlockpt};

    let master = posix_openpt(OFlag::O_RDWR | OFlag::O_NOCTTY)?;
    grantpt(&master).map_err(std::io::Error::other)?;
    unlockpt(&master).map_err(std::io::Error::other)?;

    let mut raw = nix::sys::termios::tcgetattr(&master).map_err(std::io::Error::other)?;
    nix::sys::termios::cfmakeraw(&mut raw);
    nix::sys::termios::tcsetattr(&master, nix::sys::termios::SetArg::TCSANOW, &raw)
        .map_err(std::io::Error::other)?;

    // Set non-blocking.
    let flags = fcntl(&master, FcntlArg::F_GETFL).map_err(std::io::Error::other)?;
    let new_flags = OFlag::from_bits_truncate(flags) | OFlag::O_NONBLOCK;
    fcntl(&master, FcntlArg::F_SETFL(new_flags)).map_err(std::io::Error::other)?;

    // Get slave path and create symlink.
    let slave_path = slave_name(&master)?;

    let _ = std::fs::remove_file(&config.symlink_path);
    std::os::unix::fs::symlink(&slave_path, &config.symlink_path)?;
    tracing::info!(
        "TNC PTY: {} -> {}",
        config.symlink_path.display(),
        slave_path
    );

    Ok(master)
}

/// Get the slave PTY device path portably.
#[cfg(target_os = "linux")]
fn slave_name(master: &nix::pty::PtyMaster) -> std::io::Result<String> {
    nix::pty::ptsname_r(master).map_err(std::io::Error::from)
}

/// Get the slave PTY device path portably.
///
/// Uses POSIX `ptsname` which is thread-safe on FreeBSD, OpenBSD,
/// and DragonFly.
#[cfg(all(unix, not(target_os = "linux")))]
fn slave_name(master: &nix::pty::PtyMaster) -> std::io::Result<String> {
    // SAFETY: ptsname returns a pointer to a static buffer.  On BSDs
    // the function is thread-safe; we copy the result immediately.
    unsafe { nix::pty::ptsname(master) }.map_err(std::io::Error::from)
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
        let master = open_pty(&PtyConfig {
            symlink_path: link.clone(),
        })
        .unwrap();
        nix::unistd::write(&master, b"cmd: ").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let mut buf = [0u8; 16];
        assert_eq!(
            nix::unistd::read(&master, &mut buf),
            Err(nix::errno::Errno::EAGAIN)
        );
        let _ = std::fs::remove_file(link);
    }
}
