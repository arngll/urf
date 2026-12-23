// SPDX-License-Identifier: ISC

use libc::{c_int, ssize_t};

use super::{Errno, preserving_errno, returned};

#[test]
fn a_result_is_returned_as_it_is_and_leaves_errno_alone() {
    Errno(libc::EDOM).set();
    assert_eq!(returned::<c_int>(Ok(7)), 7);
    assert_eq!(Errno::last(), Errno(libc::EDOM));
}

#[test]
fn an_error_is_returned_as_minus_one_with_errno_set() {
    Errno(libc::EDOM).set();
    assert_eq!(returned::<ssize_t>(Err(Errno(libc::ENOTCONN))), -1);
    assert_eq!(Errno::last(), Errno(libc::ENOTCONN));
}

#[test]
fn errno_is_what_it_was_before_a_call_that_preserves_it() {
    Errno(libc::EDOM).set();
    let result = preserving_errno(|| {
        Errno(libc::EAGAIN).set();
        "result"
    });
    assert_eq!(result, "result");
    assert_eq!(Errno::last(), Errno(libc::EDOM));
}
