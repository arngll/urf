// SPDX-License-Identifier: ISC

use std::ffi::CStr;

pub(crate) fn variable(name: &'static CStr) -> Option<&'static CStr> {
    // SAFETY: `getauxval` takes no pointer and has no preconditions. For a type
    // the kernel did not supply it returns 0.
    let privileged = unsafe { libc::getauxval(libc::AT_SECURE) } != 0;
    if privileged {
        return None;
    }
    // SAFETY: `name` is a `CStr`, so it is null-terminated.
    let value = unsafe { libc::getenv(name.as_ptr()) };
    if value.is_null() {
        return None;
    }
    // SAFETY: `getenv` returned a pointer that is not null, so it is a
    // null-terminated string in the environment. The string stays as it is
    // until the program changes the environment, which C does not let it do
    // while another thread reads it. Our callers copy the string at once.
    Some(unsafe { CStr::from_ptr(value) })
}
