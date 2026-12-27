// SPDX-License-Identifier: ISC

use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::OnceLock;

use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

static BEFORE_THE_RAISE: OnceLock<Rlimit> = OnceLock::new();

pub fn raise_limit() -> usize {
    let limit = getrlimit(Resource::Nofile);
    BEFORE_THE_RAISE.get_or_init(|| limit);
    let raised = Rlimit { current: limit.maximum, ..limit };
    let limit = match setrlimit(Resource::Nofile, raised) {
        Ok(()) => raised,
        Err(e) => {
            log::warn!("cannot raise the limit on open files: {e}");
            limit
        }
    };
    limit.current.and_then(|most| usize::try_from(most).ok()).unwrap_or(usize::MAX)
}

pub fn restore_limit(command: &mut Command) {
    let Some(&limit) = BEFORE_THE_RAISE.get() else {
        return;
    };
    // SAFETY: The closure runs in the child between `fork` and `exec`, so it
    // may make only calls that are safe in a signal handler. It makes one
    // system call through rustix, `setrlimit`, on a copy of the limit that it
    // owns, and does not allocate.
    unsafe {
        command.pre_exec(move || Ok(setrlimit(Resource::Nofile, limit)?));
    }
}
