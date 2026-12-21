// SPDX-License-Identifier: ISC

use std::ffi::{CStr, VaList};
use std::ptr;

use libc::{FILE, c_char, c_int, mode_t};
use rax25_wire::{Reply, Request};

use crate::errno::{Errno, returned};
use crate::kernel::{self, Descriptor};
use crate::service::{self, OnExec};

const SERVED: [&[u8]; 2] = [b"/proc/net/", b"/proc/sys/net/"];
#[cfg(not(target_env = "gnu"))]
const CREATED: mode_t = 0o666;
const NO_MODE: mode_t = 0;

enum Served {
    File(Descriptor),
    Kernel,
    Failed(Errno),
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn open(path: *const c_char, flags: c_int, mut arguments: ...) -> c_int {
    let mode = unsafe { mode(flags, &mut arguments) };
    unsafe { open_or_serve(path, flags, || kernel::open(path, flags, mode)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn open64(path: *const c_char, flags: c_int, mut arguments: ...) -> c_int {
    let mode = unsafe { mode(flags, &mut arguments) };
    unsafe { open_or_serve(path, flags, || kernel::open64(path, flags, mode)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn openat(
    directory: c_int,
    path: *const c_char,
    flags: c_int,
    mut arguments: ...
) -> c_int {
    let mode = unsafe { mode(flags, &mut arguments) };
    unsafe { open_or_serve(path, flags, || kernel::openat(directory, path, flags, mode)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn openat64(
    directory: c_int,
    path: *const c_char,
    flags: c_int,
    mut arguments: ...
) -> c_int {
    let mode = unsafe { mode(flags, &mut arguments) };
    unsafe { open_or_serve(path, flags, || kernel::openat(directory, path, flags, mode)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __open_2(path: *const c_char, flags: c_int) -> c_int {
    unsafe { open_or_serve(path, flags, || kernel::open(path, flags, NO_MODE)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __open64_2(path: *const c_char, flags: c_int) -> c_int {
    unsafe { open_or_serve(path, flags, || kernel::open64(path, flags, NO_MODE)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __openat_2(directory: c_int, path: *const c_char, flags: c_int) -> c_int {
    unsafe { open_or_serve(path, flags, || kernel::openat(directory, path, flags, NO_MODE)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __openat64_2(
    directory: c_int,
    path: *const c_char,
    flags: c_int,
) -> c_int {
    unsafe { open_or_serve(path, flags, || kernel::openat(directory, path, flags, NO_MODE)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fopen(path: *const c_char, mode: *const c_char) -> *mut FILE {
    unsafe { fopen_or_serve(path, mode) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fopen64(path: *const c_char, mode: *const c_char) -> *mut FILE {
    unsafe { fopen_or_serve(path, mode) }
}

unsafe fn mode(flags: c_int, arguments: &mut VaList<'_>) -> mode_t {
    let creates = flags & libc::O_CREAT != 0 || flags & libc::O_TMPFILE == libc::O_TMPFILE;
    if creates { unsafe { arguments.next_arg::<mode_t>() } } else { NO_MODE }
}

unsafe fn open_or_serve(path: *const c_char, flags: c_int, real: impl FnOnce() -> c_int) -> c_int {
    match unsafe { serve(path, flags) } {
        Served::File(file) => file.into_raw(),
        Served::Kernel => real(),
        Served::Failed(errno) => returned(Err(errno)),
    }
}

unsafe fn fopen_or_serve(path: *const c_char, mode: *const c_char) -> *mut FILE {
    let flags = match unsafe { flags_of(mode) } {
        Ok(flags) => flags,
        Err(errno) => {
            errno.set();
            return ptr::null_mut();
        }
    };
    match unsafe { serve(path, flags) } {
        Served::File(file) => unsafe { stream_from(file, mode) },
        Served::Kernel => unsafe { kernel_stream(path, mode, flags) },
        Served::Failed(errno) => {
            errno.set();
            ptr::null_mut()
        }
    }
}

unsafe fn stream_from(file: Descriptor, mode: *const c_char) -> *mut FILE {
    let stream = unsafe { libc::fdopen(file.raw(), mode) };
    if !stream.is_null() {
        file.into_raw();
    }
    stream
}

#[cfg(target_env = "gnu")]
unsafe fn kernel_stream(path: *const c_char, mode: *const c_char, _: c_int) -> *mut FILE {
    unsafe { kernel::fopen(path, mode) }
}

#[cfg(not(target_env = "gnu"))]
unsafe fn kernel_stream(path: *const c_char, mode: *const c_char, flags: c_int) -> *mut FILE {
    let fd = unsafe { kernel::openat(libc::AT_FDCWD, path, flags, CREATED) };
    if fd < 0 {
        return ptr::null_mut();
    }
    unsafe { stream_from(Descriptor::new(fd), mode) }
}

unsafe fn serve(path: *const c_char, flags: c_int) -> Served {
    if path.is_null() {
        return Served::Kernel;
    }
    let path = unsafe { CStr::from_ptr(path) }.to_bytes();
    let served = SERVED.iter().any(|directory| path.starts_with(directory));
    if !served || flags & libc::O_ACCMODE != libc::O_RDONLY {
        return Served::Kernel;
    }
    let on_exec = if flags & libc::O_CLOEXEC != 0 { OnExec::Close } else { OnExec::Keep };
    let Ok(answer) = service::ask(&Request::Open { path: path.to_vec() }, None, on_exec) else {
        return Served::Kernel;
    };
    match (answer.reply, answer.attached) {
        (Reply::Done { .. }, Some(file)) => Served::File(file),
        (Reply::Done { .. }, None) => Served::Failed(Errno(libc::EMFILE)),
        (Reply::Failed { errno: libc::ENOENT }, _) => Served::Kernel,
        (Reply::Failed { errno }, _) => Served::Failed(Errno(errno)),
        (Reply::Fill, _) => Served::Failed(Errno(libc::EPROTO)),
    }
}

unsafe fn flags_of(mode: *const c_char) -> Result<c_int, Errno> {
    if mode.is_null() {
        return Err(Errno(libc::EINVAL));
    }
    let mode = unsafe { CStr::from_ptr(mode) }.to_bytes();
    let (access, rest) = mode.split_first().ok_or(Errno(libc::EINVAL))?;
    Ok(rest.iter().copied().fold(access_flags(*access)?, modified))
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
