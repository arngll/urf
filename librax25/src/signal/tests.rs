// SPDX-License-Identifier: ISC

use super::{Handler, handler_of};

const A_FUNCTION: usize = 0x5000;

#[test]
fn a_function_installed_with_sa_restart_is_a_restarting_handler() {
    let flags = libc::SA_RESTART | libc::SA_SIGINFO;
    assert_eq!(handler_of(A_FUNCTION, libc::SA_RESTART), Some(Handler::Restarting));
    assert_eq!(handler_of(A_FUNCTION, flags), Some(Handler::Restarting));
}

#[test]
fn a_function_installed_without_sa_restart_is_an_interrupting_handler() {
    assert_eq!(handler_of(A_FUNCTION, 0), Some(Handler::Interrupting));
    assert_eq!(handler_of(A_FUNCTION, libc::SA_SIGINFO), Some(Handler::Interrupting));
}

#[test]
fn a_signal_left_to_its_default_or_ignored_has_no_handler_whatever_its_flags() {
    assert_eq!(handler_of(libc::SIG_DFL, 0), None);
    assert_eq!(handler_of(libc::SIG_DFL, libc::SA_RESTART), None);
    assert_eq!(handler_of(libc::SIG_IGN, 0), None);
    assert_eq!(handler_of(libc::SIG_IGN, libc::SA_RESTART), None);
}
