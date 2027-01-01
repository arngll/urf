// SPDX-License-Identifier: ISC

//! PTY management for the TNC emulator.
//!
//! Portable across Unix platforms (Linux, FreeBSD).

use urf::pty::Pty;

/// PTY configuration.
#[derive(Debug, Clone)]
pub struct PtyConfig {
    /// Path where the slave PTY symlink should be created.
    pub symlink_path: std::path::PathBuf,
}

/// Open a PTY, and create a symlink to its slave device at
/// `config.symlink_path`, where external software can open it.
pub fn open_pty(config: &PtyConfig) -> std::io::Result<Pty> {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
    use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};

    let pty = urf::pty::open()?;

    let mut raw = tcgetattr(&pty.slave)?;
    raw.make_raw();
    tcsetattr(&pty.slave, OptionalActions::Now, &raw)?;

    fcntl_setfl(&pty.master, fcntl_getfl(&pty.master)? | OFlags::NONBLOCK)?;

    let _ = std::fs::remove_file(&config.symlink_path);
    std::os::unix::fs::symlink(&pty.path, &config.symlink_path)?;
    tracing::info!("TNC PTY: {} -> {}", config.symlink_path.display(), pty.path.display());

    Ok(pty)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_tnc_says_is_not_read_back_as_if_the_program_typed_it() {
        let link = std::env::temp_dir().join(format!("kissemud-pty-{}", std::process::id()));
        let pty = open_pty(&PtyConfig { symlink_path: link.clone() }).unwrap();
        rustix::io::write(&pty.master, b"cmd: ").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let mut buf = [0u8; 16];
        assert_eq!(rustix::io::read(&pty.master, &mut buf), Err(rustix::io::Errno::AGAIN));
        let _ = std::fs::remove_file(link);
    }
}
