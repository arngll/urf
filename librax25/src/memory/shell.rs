// SPDX-License-Identifier: ISC

use std::ptr;

use libc::iovec;

use super::length_to_gather;
use crate::errno::Errno;
use crate::kernel;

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
            let length = length_to_gather(&buffer, self.length - filled)?;
            if length == 0 {
                continue;
            }
            // SAFETY: The caller of `gather` promises that `iov_base` is valid
            // for reads of `iov_len` octets, which is what `length` is.
            // `length_to_gather` checked that it is not null and that as many
            // are left in the mapping. The mapping is our own, so the two do
            // not overlap. The copy is of plain octets, which need not be
            // initialized.
            unsafe {
                ptr::copy_nonoverlapping(buffer.iov_base.cast(), self.start.add(filled), length);
            }
            filled += length;
        }
        Ok(iovec { iov_base: self.start.cast(), iov_len: filled })
    }

    pub(crate) fn unmap(self) {
        // SAFETY: `new` got `start` and `length` from `kernel::map`, and we
        // consume the `Mapping`, so nothing uses the memory after this.
        unsafe { kernel::unmap(self.start, self.length) };
    }
}
