// SPDX-License-Identifier: ISC

use libc::c_int;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Errno(pub(crate) c_int);

impl Errno {
    pub(crate) fn last() -> Self {
        // SAFETY: `__errno_location` has no preconditions, and returns the
        // address of the calling thread's `errno`, which is valid as long as
        // the thread runs. No other thread uses it.
        Self(unsafe { *libc::__errno_location() })
    }

    pub(crate) fn set(self) {
        // SAFETY: `__errno_location` returns the address of the calling
        // thread's own `errno`, which is valid for writes as long as the thread
        // runs.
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
