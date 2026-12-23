// SPDX-License-Identifier: ISC

use std::ffi::CStr;
use std::{ptr, slice};

use libc::{c_char, c_void};

use crate::errno::Errno;

pub(crate) unsafe fn octets<'a>(pointer: *const c_void, length: usize) -> Result<&'a [u8], Errno> {
    if length == 0 {
        return Ok(&[]);
    }
    if pointer.is_null() {
        return Err(Errno(libc::EFAULT));
    }
    // SAFETY: The caller of `octets` promises that `pointer` is valid for reads
    // of `length` octets, that they are initialized, and that nothing writes
    // them while the slice is in use. We checked above that it is not null, and
    // a `u8` has no alignment to meet.
    Ok(unsafe { slice::from_raw_parts(pointer.cast(), length) })
}

pub(crate) unsafe fn string<'a>(pointer: *const c_char) -> Option<&'a [u8]> {
    if pointer.is_null() {
        return None;
    }
    // SAFETY: `pointer` is not null, as we checked above, and the caller of
    // `string` promises that it is a null-terminated string that nothing writes
    // while the slice is in use.
    Some(unsafe { CStr::from_ptr(pointer) }.to_bytes())
}

pub(crate) unsafe fn write(data: &[u8], pointer: *mut c_void) -> Result<(), Errno> {
    if data.is_empty() {
        return Ok(());
    }
    if pointer.is_null() {
        return Err(Errno(libc::EFAULT));
    }
    // SAFETY: The caller of `write` promises that `pointer` is valid for writes
    // of `data.len()` octets that do not overlap `data`. We checked above that
    // it is not null, and `data` is a slice, so it is valid for reads of its
    // own length.
    unsafe { ptr::copy_nonoverlapping(data.as_ptr(), pointer.cast(), data.len()) };
    Ok(())
}

pub(crate) unsafe fn entries<'a, T>(pointer: *mut T, count: usize) -> Result<&'a mut [T], Errno> {
    if count == 0 {
        return Ok(&mut []);
    }
    if pointer.is_null() {
        return Err(Errno(libc::EFAULT));
    }
    // SAFETY: The caller of `entries` promises that `pointer` is aligned, that
    // it addresses `count` initialized values of `T`, and that nothing else
    // uses them while the slice is in use. We checked above that it is not
    // null.
    Ok(unsafe { slice::from_raw_parts_mut(pointer, count) })
}
