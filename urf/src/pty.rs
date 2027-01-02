// SPDX-License-Identifier: ISC

use std::ffi::{CString, OsString};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

use rustix::fs::{Mode, OFlags};
use rustix::pty::{OpenptFlags, grantpt, openpt, unlockpt};

const READ_AND_WRITE: OpenptFlags = OpenptFlags::RDWR.union(OpenptFlags::NOCTTY);

pub struct Pty {
    pub master: OwnedFd,
    pub slave: OwnedFd,
    pub path: PathBuf,
}

pub fn open() -> io::Result<Pty> {
    let master = open_master()?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let path = PathBuf::from(OsString::from_vec(slave_name(&master)?.into_bytes()));
    let slave =
        rustix::fs::open(&path, OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC, Mode::empty())?;
    #[cfg(target_os = "illumos")]
    make_terminal(&slave)?;
    Ok(Pty { master, slave, path })
}

#[cfg(target_os = "illumos")]
fn make_terminal(slave: &OwnedFd) -> io::Result<()> {
    use std::os::fd::AsRawFd;

    for module in [c"ptem", c"ldterm", c"ttcompat"] {
        // SAFETY: `I_PUSH` takes the null-terminated name of a module, and
        // `module` is a `CStr`. The system only reads it.
        if unsafe { libc::ioctl(slave.as_raw_fd(), libc::I_PUSH, module.as_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(any(target_os = "freebsd", target_os = "linux", target_os = "netbsd"))]
fn open_master() -> io::Result<OwnedFd> {
    Ok(openpt(READ_AND_WRITE | OpenptFlags::CLOEXEC)?)
}

#[cfg(not(any(target_os = "freebsd", target_os = "linux", target_os = "netbsd")))]
fn open_master() -> io::Result<OwnedFd> {
    let master = openpt(READ_AND_WRITE)?;
    rustix::io::fcntl_setfd(&master, rustix::io::FdFlags::CLOEXEC)?;
    Ok(master)
}

#[cfg(not(any(target_os = "dragonfly", target_os = "netbsd", target_os = "openbsd")))]
fn slave_name(master: &OwnedFd) -> io::Result<CString> {
    Ok(rustix::pty::ptsname(master, Vec::new())?)
}

#[cfg(any(target_os = "dragonfly", target_os = "netbsd", target_os = "openbsd"))]
fn slave_name(master: &OwnedFd) -> io::Result<CString> {
    use std::ffi::CStr;
    use std::os::fd::AsRawFd;
    use std::sync::{Mutex, PoisonError};

    static BUFFER: Mutex<()> = Mutex::new(());

    let _held = BUFFER.lock().unwrap_or_else(PoisonError::into_inner);
    // SAFETY: `master` is an open descriptor. `ptsname` writes to a buffer of
    // its own that the next call overwrites. This is the only place in the
    // workspace that calls it, and `BUFFER` is locked until we return.
    let name = unsafe { libc::ptsname(master.as_raw_fd()) };
    if name.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `name` is not null, so it points to the null-terminated string
    // that `ptsname` wrote, and nothing overwrites it while we hold `BUFFER`.
    Ok(unsafe { CStr::from_ptr(name) }.to_owned())
}

#[cfg(test)]
mod tests {
    use std::fs::{File, OpenOptions};
    use std::io::{Read, Write};

    use super::*;

    #[test]
    fn what_a_program_writes_to_the_path_is_read_from_its_own_master() {
        let (first, second) = (open().unwrap(), open().unwrap());
        for (pty, said) in [(second, b"second"), (first, b"first.")] {
            let mut program = OpenOptions::new().write(true).open(&pty.path).unwrap();
            program.write_all(said).unwrap();
            let mut heard = [0; 6];
            File::from(pty.master).read_exact(&mut heard).unwrap();
            assert_eq!(&heard, said);
        }
    }

    #[test]
    fn a_program_that_opens_the_path_has_a_terminal() {
        let pty = open().unwrap();
        let program = File::open(&pty.path).unwrap();
        assert!(rustix::termios::isatty(&program));
        rustix::termios::tcgetattr(&program).unwrap();
    }

    #[test]
    fn a_program_that_is_started_inherits_neither_end() {
        let Pty { master, slave, .. } = open().unwrap();
        for end in [master, slave] {
            let flags = rustix::io::fcntl_getfd(end).unwrap();
            assert_eq!(flags, rustix::io::FdFlags::CLOEXEC);
        }
    }
}
