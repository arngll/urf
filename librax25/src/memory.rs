// SPDX-License-Identifier: ISC

use std::ffi::CStr;
use std::ptr;

use libc::{c_char, c_void, iovec};

use crate::errno::Errno;
use crate::kernel;

#[cfg(test)]
mod tests;

pub(crate) const NONE: iovec = iovec { iov_base: ptr::null_mut(), iov_len: 0 };

pub(crate) struct Mapping {
    start: *mut u8,
    length: usize,
}

impl Mapping {
    pub(crate) fn new(length: usize) -> Result<Self, Errno> {
        let length = length.max(1);
        let start = kernel::map(length).ok_or_else(Errno::last)?;
        Ok(Self { start, length })
    }

    pub(crate) unsafe fn gather(
        &self,
        buffers: *const iovec,
        count: usize,
    ) -> Result<iovec, Errno> {
        let mut filled = 0;
        for index in 0..count {
            // SAFETY: The caller of `gather` promises `count` valid `iovec`
            // structures at `buffers`, and `index` is less than `count`.
            let buffer = unsafe { buffers.add(index).read() };
            if buffer.iov_len == 0 {
                continue;
            }
            if buffer.iov_base.is_null() {
                return Err(Errno(libc::EFAULT));
            }
            if buffer.iov_len > self.length - filled {
                return Err(Errno(libc::EMSGSIZE));
            }
            // SAFETY: The caller of `gather` promises that `iov_base` is valid
            // for reads of `iov_len` octets, and we checked above that it is
            // not null and that as many are left in the mapping. The mapping is
            // our own, so the two do not overlap. The copy is of plain octets,
            // which need not be initialized.
            unsafe {
                ptr::copy_nonoverlapping(
                    buffer.iov_base.cast(),
                    self.start.add(filled),
                    buffer.iov_len,
                );
            }
            filled += buffer.iov_len;
        }
        Ok(iovec { iov_base: self.start.cast(), iov_len: filled })
    }

    pub(crate) fn unmap(self) {
        // SAFETY: `new` got `start` and `length` from `kernel::map`, and we
        // consume the `Mapping`, so nothing uses the memory after this.
        unsafe { kernel::unmap(self.start, self.length) };
    }
}

pub(crate) fn octets(octets: &[u8]) -> iovec {
    iovec { iov_base: octets.as_ptr().cast_mut().cast(), iov_len: octets.len() }
}

pub(crate) fn given(pointer: *const c_void, length: usize) -> Result<iovec, Errno> {
    if length != 0 && pointer.is_null() {
        return Err(Errno(libc::EFAULT));
    }
    Ok(iovec { iov_base: pointer.cast_mut(), iov_len: length })
}

pub(crate) unsafe fn total_length(buffers: *const iovec, count: usize) -> usize {
    let mut total: usize = 0;
    for index in 0..count {
        // SAFETY: The caller of `total_length` promises `count` valid `iovec`
        // structures at `buffers`, and `index` is less than `count`. We only
        // read them, as other threads may be doing.
        let buffer = unsafe { buffers.add(index).read() };
        total = total.saturating_add(buffer.iov_len);
    }
    total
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
