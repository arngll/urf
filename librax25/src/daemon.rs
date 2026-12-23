// SPDX-License-Identifier: ISC

use libc::c_int;

const STARTED: c_int = 1;
const NOT_STARTED: c_int = 0;

#[unsafe(no_mangle)]
pub extern "C" fn daemon_start(ignore_children: c_int) -> c_int {
    // SAFETY: `daemon` takes two integers. It forks, and the child runs on with
    // a copy of this thread alone, which is what the program asked for when it
    // called `daemon_start`.
    if unsafe { libc::daemon(0, 0) } < 0 {
        return NOT_STARTED;
    }
    if ignore_children != 0 {
        // SAFETY: `SIG_IGN` is not a function of ours, so no code runs in a
        // signal handler because of this call.
        unsafe { libc::signal(libc::SIGCHLD, libc::SIG_IGN) };
    }
    STARTED
}
