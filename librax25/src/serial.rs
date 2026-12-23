// SPDX-License-Identifier: ISC

use std::ffi::CString;

use rustix::fd::OwnedFd;
use rustix::fs::{CWD, Mode, OFlags};
use rustix::io::Errno;
use rustix::process::{Pid, getpid, test_kill_process};

#[cfg(not(test))]
mod shell;
#[cfg(test)]
mod tests;

const LONGEST_CONTENT: usize = 64;

pub(crate) struct Lock(CString);

enum Holder {
    Nobody,
    Ended,
    ThisProcess,
    Another,
}

impl Lock {
    pub(crate) fn of(line: &[u8], directory: &[u8]) -> Result<Self, Errno> {
        let name = line.rsplit(|&octet| octet == b'/').next().unwrap_or_default();
        if name.is_empty() {
            return Err(Errno::INVAL);
        }
        let path = CString::new([directory, b"/LCK..", name].concat());
        Ok(Self(path.map_err(|_| Errno::INVAL)?))
    }

    pub(crate) fn is_held(&self) -> bool {
        matches!(self.holder(), Holder::Another)
    }

    pub(crate) fn take(&self) -> Result<(), Errno> {
        match self.holder() {
            Holder::Nobody => {}
            Holder::Ended | Holder::ThisProcess => self.remove()?,
            Holder::Another => return Err(Errno::EXIST),
        }
        let new = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
        let mode = Mode::RUSR | Mode::WUSR | Mode::RGRP | Mode::ROTH;
        let file = rustix::fs::openat(CWD, &self.0, new, mode)?;
        write_process_id(&file).inspect_err(|_| {
            let _ = self.remove();
        })
    }

    pub(crate) fn remove(&self) -> Result<(), Errno> {
        rustix::fs::unlink(&self.0)
    }

    fn holder(&self) -> Holder {
        let content = match self.content() {
            Ok(content) => content,
            Err(Errno::NOENT) => return Holder::Nobody,
            Err(_) => return Holder::Another,
        };
        let Some(process) = process_named(&content) else { return Holder::Another };
        if process == getpid() {
            return Holder::ThisProcess;
        }
        match test_kill_process(process) {
            Err(Errno::SRCH) => Holder::Ended,
            _ => Holder::Another,
        }
    }

    fn content(&self) -> Result<Vec<u8>, Errno> {
        let read = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let file = rustix::fs::openat(CWD, &self.0, read, Mode::empty())?;
        let mut content = [0; LONGEST_CONTENT];
        let length = rustix::io::read(&file, &mut content)?;
        Ok(content[..length].to_vec())
    }
}

fn write_process_id(file: &OwnedFd) -> Result<(), Errno> {
    let line = format!("{:>10}\n", getpid().as_raw_nonzero());
    match rustix::io::write(file, line.as_bytes())? {
        written if written == line.len() => Ok(()),
        _ => Err(Errno::NOSPC),
    }
}

fn process_named(content: &[u8]) -> Option<Pid> {
    let number = std::str::from_utf8(content).ok()?.trim().parse().ok()?;
    if number > 0 { Pid::from_raw(number) } else { None }
}
