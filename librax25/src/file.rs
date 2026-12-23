// SPDX-License-Identifier: ISC

use std::ffi::{CStr, VaList};
use std::ptr;

use libc::{FILE, c_char, c_int, mode_t, off_t};
use rax25_wire::{Head, ReplyHead};

use crate::descriptor::Descriptor;
use crate::errno::{Errno, returned};
use crate::kernel;
use crate::memory;
use crate::service::{self, OnExec};

#[cfg(test)]
mod tests;

const SERVED: [&[u8]; 2] = [b"/proc/net/", b"/proc/sys/net/"];
#[cfg(not(target_env = "gnu"))]
const CREATED: mode_t = 0o666;
const NO_MODE: mode_t = 0;

enum Served {
    File(Descriptor),
    Kernel,
    Failed(Errno),
}

#[expect(invalid_runtime_symbol_definitions)]
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn open(path: *const c_char, flags: c_int, arguments: ...) -> c_int {
    // SAFETY: The caller of `open` must pass a mode after `flags` when `flags`
    // create a file, and nothing has read `arguments` yet.
    let mode = unsafe { mode(flags, arguments) };
    // SAFETY: The caller of `open` must pass a null-terminated `path`, which
    // both `open_or_serve` and `kernel::open` need.
    unsafe { open_or_serve(path, flags, || kernel::open(path, flags, mode)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn open64(path: *const c_char, flags: c_int, arguments: ...) -> c_int {
    // SAFETY: The caller of `open64` must pass a mode after `flags` when
    // `flags` create a file, and nothing has read `arguments` yet.
    let mode = unsafe { mode(flags, arguments) };
    // SAFETY: The caller of `open64` must pass a null-terminated `path`, which
    // both `open_or_serve` and `kernel::open64` need.
    unsafe { open_or_serve(path, flags, || kernel::open64(path, flags, mode)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn openat(
    directory: c_int,
    path: *const c_char,
    flags: c_int,
    arguments: ...
) -> c_int {
    // SAFETY: The caller of `openat` must pass a mode after `flags` when
    // `flags` create a file, and nothing has read `arguments` yet.
    let mode = unsafe { mode(flags, arguments) };
    // SAFETY: The caller of `openat` must pass a null-terminated `path`, which
    // both `open_or_serve` and `kernel::openat` need.
    unsafe { open_or_serve(path, flags, || kernel::openat(directory, path, flags, mode)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn openat64(
    directory: c_int,
    path: *const c_char,
    flags: c_int,
    arguments: ...
) -> c_int {
    // SAFETY: The caller of `openat64` must pass a mode after `flags` when
    // `flags` create a file, and nothing has read `arguments` yet.
    let mode = unsafe { mode(flags, arguments) };
    // SAFETY: The caller of `openat64` must pass a null-terminated `path`,
    // which both `open_or_serve` and `kernel::openat` need.
    unsafe { open_or_serve(path, flags, || kernel::openat(directory, path, flags, mode)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn __open_2(path: *const c_char, flags: c_int) -> c_int {
    // SAFETY: The C library's headers turn a call to `open` into this one, so
    // `path` is the null-terminated string `open` requires.
    unsafe { open_or_serve(path, flags, || kernel::open(path, flags, NO_MODE)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn __open64_2(path: *const c_char, flags: c_int) -> c_int {
    // SAFETY: The C library's headers turn a call to `open64` into this one, so
    // `path` is the null-terminated string `open64` requires.
    unsafe { open_or_serve(path, flags, || kernel::open64(path, flags, NO_MODE)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __openat_2(directory: c_int, path: *const c_char, flags: c_int) -> c_int {
    // SAFETY: The C library's headers turn a call to `openat` into this one, so
    // `path` is the null-terminated string `openat` requires.
    unsafe { open_or_serve(path, flags, || kernel::openat(directory, path, flags, NO_MODE)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __openat64_2(
    directory: c_int,
    path: *const c_char,
    flags: c_int,
) -> c_int {
    // SAFETY: The C library's headers turn a call to `openat64` into this one,
    // so `path` is the null-terminated string `openat64` requires.
    unsafe { open_or_serve(path, flags, || kernel::openat(directory, path, flags, NO_MODE)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn fopen(path: *const c_char, mode: *const c_char) -> *mut FILE {
    // SAFETY: The caller of `fopen` must pass two null-terminated strings, and
    // we pass both on unchanged.
    unsafe { fopen_or_serve(path, mode) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn fopen64(path: *const c_char, mode: *const c_char) -> *mut FILE {
    // SAFETY: The caller of `fopen64` must pass two null-terminated strings,
    // and we pass both on unchanged.
    unsafe { fopen_or_serve(path, mode) }
}

pub(crate) fn contents(path: &CStr) -> Result<Vec<u8>, Errno> {
    let flags = libc::O_RDONLY | libc::O_CLOEXEC;
    let path = path.as_ptr();
    // SAFETY: `path` came from a `CStr`, so it is null-terminated, which is
    // what both `open_or_serve` and `kernel::openat` need.
    let fd = unsafe {
        open_or_serve(path, flags, || kernel::openat(libc::AT_FDCWD, path, flags, NO_MODE))
    };
    if fd < 0 {
        return Err(Errno::last());
    }
    let file = Descriptor::new(fd);
    let contents = read_to_end(&file);
    file.close();
    contents
}

fn read_to_end(file: &Descriptor) -> Result<Vec<u8>, Errno> {
    let mut contents = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let read = kernel::pread(file.raw(), &mut buffer, contents.len() as off_t);
        match usize::try_from(read) {
            Ok(0) => return Ok(contents),
            Ok(length) => contents.extend_from_slice(&buffer[..length]),
            Err(_) => return Err(Errno::last()),
        }
    }
}

unsafe fn mode(flags: c_int, mut arguments: VaList<'_>) -> mode_t {
    let creates = flags & libc::O_CREAT != 0 || flags & libc::O_TMPFILE == libc::O_TMPFILE;
    // SAFETY: The flags create a file, so the caller of `mode` promises that
    // the next argument is a mode. A `mode_t` is an `unsigned int`, which C
    // passes to a variadic function without converting it.
    if creates { unsafe { arguments.next_arg::<mode_t>() } } else { NO_MODE }
}

unsafe fn open_or_serve(
    path: *const c_char,
    flags: c_int,
    real: impl FnOnce() -> c_int + Copy,
) -> c_int {
    // SAFETY: The caller of `open_or_serve` promises that `path` is null or a
    // null-terminated string, which is what `served_descriptor` needs.
    match unsafe { served_descriptor(path, flags) } {
        Some(fd) => fd,
        None => real(),
    }
}

unsafe fn served_descriptor(path: *const c_char, flags: c_int) -> Option<c_int> {
    // SAFETY: The caller of `served_descriptor` promises that `path` is null or
    // a null-terminated string, which is what `serve` needs.
    match unsafe { serve(path, flags) } {
        Served::File(file) => Some(file.into_raw()),
        Served::Kernel => None,
        Served::Failed(errno) => Some(returned(Err(errno))),
    }
}

unsafe fn fopen_or_serve(path: *const c_char, mode: *const c_char) -> *mut FILE {
    // SAFETY: The caller of `fopen_or_serve` promises that `mode` is null or a
    // null-terminated string, which is what `flags_of` needs.
    let flags = match unsafe { flags_of(mode) } {
        Ok(flags) => flags,
        Err(errno) => {
            errno.set();
            return ptr::null_mut();
        }
    };
    // SAFETY: The caller of `fopen_or_serve` promises that `path` is null or a
    // null-terminated string. `flags_of` succeeded, so `mode` is not null, and
    // the caller promises that it is a null-terminated string.
    match unsafe { served_stream(path, mode, flags) } {
        Some(stream) => stream,
        // SAFETY: `path` and `mode` are the strings the caller of
        // `fopen_or_serve` passed, and we pass them on unchanged.
        None => unsafe { kernel_stream(path, mode, flags) },
    }
}

unsafe fn served_stream(
    path: *const c_char,
    mode: *const c_char,
    flags: c_int,
) -> Option<*mut FILE> {
    // SAFETY: The caller of `served_stream` promises that `path` is null or a
    // null-terminated string, which is what `serve` needs.
    match unsafe { serve(path, flags) } {
        // SAFETY: The caller of `served_stream` promises that `mode` is a
        // null-terminated string.
        Served::File(file) => Some(unsafe { stream_from(file, mode) }),
        Served::Kernel => None,
        Served::Failed(errno) => {
            errno.set();
            Some(ptr::null_mut())
        }
    }
}

unsafe fn stream_from(file: Descriptor, mode: *const c_char) -> *mut FILE {
    // SAFETY: `file` holds an open descriptor, and the caller of `stream_from`
    // promises that `mode` is a null-terminated string. When `fdopen` succeeds
    // the stream owns the descriptor, and we do not close `file` then.
    let stream = unsafe { libc::fdopen(file.raw(), mode) };
    if stream.is_null() {
        let errno = Errno::last();
        file.close();
        errno.set();
    }
    stream
}

#[cfg(target_env = "gnu")]
unsafe fn kernel_stream(path: *const c_char, mode: *const c_char, _: c_int) -> *mut FILE {
    // SAFETY: The caller of `kernel_stream` makes the promises that the caller
    // of `fopen` does, and we pass both strings on unchanged.
    unsafe { kernel::fopen(path, mode) }
}

#[cfg(not(target_env = "gnu"))]
unsafe fn kernel_stream(path: *const c_char, mode: *const c_char, flags: c_int) -> *mut FILE {
    // SAFETY: The caller of `kernel_stream` promises that `path` is a
    // null-terminated string.
    let fd = unsafe { kernel::openat(libc::AT_FDCWD, path, flags, CREATED) };
    if fd < 0 {
        return ptr::null_mut();
    }
    // SAFETY: `fd` was opened just above and nothing else has it, so the
    // `Descriptor` may own it. The caller of `kernel_stream` promises that
    // `mode` is a null-terminated string.
    unsafe { stream_from(Descriptor::new(fd), mode) }
}

unsafe fn serve(path: *const c_char, flags: c_int) -> Served {
    if path.is_null() {
        return Served::Kernel;
    }
    // SAFETY: `path` is not null, as we checked above, and the caller of
    // `serve` promises that it is a null-terminated string. We are done with it
    // before we return.
    let path = unsafe { CStr::from_ptr(path) }.to_bytes();
    let served = SERVED.iter().any(|directory| path.starts_with(directory));
    if !served || flags & libc::O_ACCMODE != libc::O_RDONLY {
        return Served::Kernel;
    }
    let on_exec = if flags & libc::O_CLOEXEC != 0 { OnExec::Close } else { OnExec::Keep };
    let path = memory::octets(path);
    // SAFETY: `memory::NONE` has no octets, so nothing is written to it.
    let asked = unsafe { service::ask(Head::open(), &[path], memory::NONE, on_exec) };
    let Ok(answer) = asked else {
        return Served::Kernel;
    };
    match (answer.reply, answer.attached) {
        (ReplyHead::Done { .. }, Some(file)) => Served::File(file),
        (ReplyHead::Done { .. }, None) => Served::Failed(Errno(libc::EMFILE)),
        (ReplyHead::Failed { errno: libc::ENOENT }, _) => Served::Kernel,
        (ReplyHead::Failed { errno }, _) => Served::Failed(Errno(errno)),
        (ReplyHead::Fill, _) => Served::Failed(Errno(libc::EPROTO)),
    }
}

unsafe fn flags_of(mode: *const c_char) -> Result<c_int, Errno> {
    if mode.is_null() {
        return Err(Errno(libc::EINVAL));
    }
    // SAFETY: `mode` is not null, as we checked above, and the caller of
    // `flags_of` promises that it is a null-terminated string. We are done with
    // it before we return.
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
