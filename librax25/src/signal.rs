// SPDX-License-Identifier: ISC

use libc::{c_int, sighandler_t};

mod set;
#[cfg(not(test))]
mod shell;
#[cfg(test)]
mod tests;

#[cfg(not(test))]
pub(crate) use shell::Blocked;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Handler {
    Restarting,
    Interrupting,
}

fn handler_of(action: sighandler_t, flags: c_int) -> Option<Handler> {
    if action == libc::SIG_DFL || action == libc::SIG_IGN {
        return None;
    }
    if flags & libc::SA_RESTART != 0 {
        Some(Handler::Restarting)
    } else {
        Some(Handler::Interrupting)
    }
}
