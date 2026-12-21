// SPDX-License-Identifier: ISC

use libc::c_int;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Errno(pub(crate) c_int);

impl Errno {
    pub(crate) fn last() -> Self {
        Self(unsafe { *libc::__errno_location() })
    }

    pub(crate) fn set(self) {
        unsafe { *libc::__errno_location() = self.0 };
    }
}

pub(crate) fn preserving_errno<T>(call: impl FnOnce() -> T) -> T {
    let saved = Errno::last();
    let result = call();
    saved.set();
    result
}

pub(crate) fn returned<T: From<i8>>(result: Result<T, Errno>) -> T {
    match result {
        Ok(value) => value,
        Err(errno) => {
            errno.set();
            T::from(-1)
        }
    }
}
