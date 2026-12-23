// SPDX-License-Identifier: ISC

use std::fmt;

use crate::errno::preserving_errno;
use crate::kernel;

pub(crate) fn report(message: impl fmt::Display) {
    let line = format!("librax25: {message}\n");
    preserving_errno(|| kernel::write(libc::STDERR_FILENO, line.as_bytes()));
}
