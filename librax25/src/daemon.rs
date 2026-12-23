// SPDX-License-Identifier: ISC

use libc::c_int;

const STARTED: c_int = 1;
const NOT_STARTED: c_int = 0;
const INIT: libc::pid_t = 1;

#[unsafe(no_mangle)]
pub extern "C" fn daemon_start(ignore_children: c_int) -> c_int {
    // SAFETY: `getppid` takes no arguments and cannot fail.
    let parent = unsafe { libc::getppid() };
    if parent != INIT && !detached() {
        return NOT_STARTED;
    }
    // SAFETY: The path is a null-terminated string that is never freed.
    if unsafe { libc::chdir(c"/".as_ptr()) } < 0 {
        return NOT_STARTED;
    }
    // SAFETY: `umask` takes an integer and cannot fail.
    unsafe { libc::umask(0) };
    if ignore_children != 0 {
        ignore(libc::SIGCHLD);
    }
    STARTED
}

fn detached() -> bool {
    for signal in [libc::SIGTTOU, libc::SIGTTIN, libc::SIGTSTP] {
        ignore(signal);
    }
    // SAFETY: `fork` takes no arguments. The child runs on with a copy of this
    // thread alone, which is what the program asked for when it called
    // `daemon_start`.
    match unsafe { libc::fork() } {
        -1 => false,
        0 => {
            // SAFETY: `setsid` takes no arguments and touches no memory.
            unsafe { libc::setsid() };
            true
        }
        // SAFETY: `exit` takes an integer. It runs the program's exit handlers
        // and flushes its streams, as it does when the program calls it. The
        // child has its own copy of both, so nothing here changes them there.
        _ => unsafe { libc::exit(0) },
    }
}

fn ignore(signal: c_int) {
    // SAFETY: `SIG_IGN` is not a function of ours, so no code runs in a signal
    // handler because of this call.
    unsafe { libc::signal(signal, libc::SIG_IGN) };
}
