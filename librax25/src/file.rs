// SPDX-License-Identifier: ISC

use libc::c_int;

use crate::descriptor::Descriptor;
use crate::errno::Errno;
use crate::service::{Answer, Failure, OnExec};

#[cfg(not(test))]
mod shell;
#[cfg(test)]
mod tests;

#[cfg(not(test))]
pub(crate) use shell::contents;

const SERVED: [&[u8]; 2] = [b"/proc/net/", b"/proc/sys/net/"];
const MODIFIERS_GLIBC_READS: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Kernel,
    Lsockemud(OnExec),
}

#[derive(Debug, PartialEq, Eq)]
enum Served {
    File(Descriptor),
    Kernel,
    Failed(Errno),
}

fn creates(flags: c_int) -> bool {
    flags & libc::O_CREAT != 0 || flags & libc::O_TMPFILE == libc::O_TMPFILE
}

fn asked(path: &[u8], flags: c_int) -> Asked {
    let served = SERVED.iter().any(|directory| path.starts_with(directory));
    if !served || flags & libc::O_ACCMODE != libc::O_RDONLY {
        return Asked::Kernel;
    }
    let on_exec = if flags & libc::O_CLOEXEC != 0 { OnExec::Close } else { OnExec::Keep };
    Asked::Lsockemud(on_exec)
}

fn served(asked: Result<Answer, Failure>) -> Served {
    let Ok(answer) = asked else { return Served::Kernel };
    match answer.descriptor() {
        Ok(file) => Served::File(file),
        Err(Errno(libc::ENOENT)) => Served::Kernel,
        Err(errno) => Served::Failed(errno),
    }
}

fn flags_of(mode: Option<&[u8]>) -> Result<c_int, Errno> {
    let (access, rest) = mode.and_then(<[u8]>::split_first).ok_or(Errno(libc::EINVAL))?;
    Ok(modifiers(rest).iter().copied().fold(access_flags(*access)?, modified))
}

fn modifiers(rest: &[u8]) -> &[u8] {
    if !cfg!(target_env = "gnu") {
        return rest;
    }
    let read = &rest[..rest.len().min(MODIFIERS_GLIBC_READS)];
    match read.iter().position(|octet| *octet == b',') {
        Some(comma) => &read[..comma],
        None => read,
    }
}

fn access_flags(access: u8) -> Result<c_int, Errno> {
    match access {
        b'r' => Ok(libc::O_RDONLY),
        b'w' => Ok(libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC),
        b'a' => Ok(libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND),
        _ => Err(Errno(libc::EINVAL)),
    }
}

fn modified(flags: c_int, octet: u8) -> c_int {
    match octet {
        b'+' => flags & !libc::O_ACCMODE | libc::O_RDWR,
        b'x' => flags | libc::O_EXCL,
        b'e' => flags | libc::O_CLOEXEC,
        _ => flags,
    }
}
