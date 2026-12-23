// SPDX-License-Identifier: ISC

use std::ffi::OsString;

pub(crate) fn variable(name: &str) -> Option<OsString> {
    // SAFETY: `getauxval` takes no pointer and has no preconditions. For a type
    // the kernel did not supply it returns 0.
    let privileged = unsafe { libc::getauxval(libc::AT_SECURE) } != 0;
    if privileged { None } else { std::env::var_os(name) }
}
