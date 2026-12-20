// SPDX-License-Identifier: ISC

use std::{ptr, slice};

use libc::c_void;

use crate::errno::Errno;

pub(crate) unsafe fn octets<'a>(pointer: *const c_void, length: usize) -> Result<&'a [u8], Errno> {
    if length == 0 {
        return Ok(&[]);
    }
    if pointer.is_null() {
        return Err(Errno(libc::EFAULT));
    }
    Ok(unsafe { slice::from_raw_parts(pointer.cast(), length) })
}

pub(crate) unsafe fn write(data: &[u8], pointer: *mut c_void) -> Result<(), Errno> {
    if data.is_empty() {
        return Ok(());
    }
    if pointer.is_null() {
        return Err(Errno(libc::EFAULT));
    }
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
    Ok(unsafe { slice::from_raw_parts_mut(pointer, count) })
}
