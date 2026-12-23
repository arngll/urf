// SPDX-License-Identifier: ISC

use std::mem::{self, ManuallyDrop};
use std::ptr;

use libc::{c_int, pollfd, sigset_t};

use crate::errno::Errno;
use crate::kernel::{self, Descriptor};

pub(crate) struct Blocked {
    program: sigset_t,
    deliverable: sigset_t,
    pending: ManuallyDrop<Descriptor>,
}

pub(crate) enum Handler {
    Restarting,
    Interrupting,
}

impl Blocked {
    pub(crate) fn all() -> Result<Self, Errno> {
        let program = mask()?;
        let deliverable = every_but(&program);
        let pending = readable_while_pending(&deliverable)?;
        set_mask(&every())?;
        Ok(Self { program, deliverable, pending: ManuallyDrop::new(pending) })
    }

    pub(crate) fn interrupted_before_readable(&self, fd: c_int) -> Result<Option<Handler>, Errno> {
        while !readable_before_signal(fd, &self.pending)? {
            if let Some(handler) = act_on_pending(&self.deliverable)? {
                return Ok(Some(handler));
            }
        }
        Ok(None)
    }
}

impl Drop for Blocked {
    fn drop(&mut self) {
        // SAFETY: This is the only place that drops `pending`, and `drop` runs
        // once. Nothing uses `pending` afterward.
        unsafe { ManuallyDrop::drop(&mut self.pending) };
        let _ = set_mask(&self.program);
    }
}

fn readable_while_pending(signals: &sigset_t) -> Result<Descriptor, Errno> {
    // SAFETY: `signals` is a reference to an initialized `sigset_t`, which
    // `signalfd` only reads. The -1 asks for a new descriptor.
    let fd = unsafe { libc::signalfd(-1, signals, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK) };
    if fd < 0 {
        return Err(Errno::last());
    }
    Ok(Descriptor::new(fd))
}

fn readable_before_signal(fd: c_int, signals: &Descriptor) -> Result<bool, Errno> {
    let mut polled = [
        pollfd { fd, events: libc::POLLIN, revents: 0 },
        pollfd { fd: signals.raw(), events: libc::POLLIN, revents: 0 },
    ];
    while kernel::ppoll(&mut polled, None) < 0 {
        let errno = Errno::last();
        if errno != Errno(libc::EINTR) {
            return Err(errno);
        }
    }
    let [readable, _] = polled;
    Ok(readable.revents != 0)
}

fn act_on_pending(deliverable: &sigset_t) -> Result<Option<Handler>, Errno> {
    let pending = pending_among(deliverable)?;
    if let Some(handler) = first_handler(&pending)? {
        return Ok(Some(handler));
    }
    deliver(&pending)?;
    Ok(None)
}

fn pending_among(deliverable: &sigset_t) -> Result<sigset_t, Errno> {
    let mut pending = empty();
    // SAFETY: `pending` is an initialized `sigset_t` of our own, and
    // `sigpending` writes one `sigset_t`.
    if unsafe { libc::sigpending(&mut pending) } < 0 {
        return Err(Errno::last());
    }
    let mut among = empty();
    for signal in members(&pending).filter(|&signal| is_member(deliverable, signal)) {
        // SAFETY: `among` is initialized by `empty`, and `signal` is a valid
        // signal number, since `members` yields only numbers from 1 to
        // `SIGRTMAX`.
        unsafe { libc::sigaddset(&mut among, signal) };
    }
    Ok(among)
}

fn first_handler(pending: &sigset_t) -> Result<Option<Handler>, Errno> {
    for signal in members(pending) {
        // SAFETY: `sigaction` holds integers, a `sigset_t` and an optional
        // function pointer, for which zero is `None`.
        let mut action: libc::sigaction = unsafe { mem::zeroed() };
        // SAFETY: The null pointer says that we install no action, and `action`
        // is a local that `sigaction` may write the current one to.
        if unsafe { libc::sigaction(signal, ptr::null(), &mut action) } < 0 {
            return Err(Errno::last());
        }
        if action.sa_sigaction == libc::SIG_DFL || action.sa_sigaction == libc::SIG_IGN {
            continue;
        }
        if action.sa_flags & libc::SA_RESTART != 0 {
            return Ok(Some(Handler::Restarting));
        }
        return Ok(Some(Handler::Interrupting));
    }
    Ok(None)
}

fn deliver(pending: &sigset_t) -> Result<(), Errno> {
    set_mask(&every_but(pending))?;
    set_mask(&every())
}

fn mask() -> Result<sigset_t, Errno> {
    let mut mask = empty();
    // SAFETY: The null pointer says that we change no mask, and `mask` is an
    // initialized `sigset_t` of our own that the current one is written to.
    match unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, ptr::null(), &mut mask) } {
        0 => Ok(mask),
        errno => Err(Errno(errno)),
    }
}

fn set_mask(mask: &sigset_t) -> Result<(), Errno> {
    // SAFETY: `mask` is a reference to an initialized `sigset_t`, which
    // `pthread_sigmask` only reads. The null pointer says that we do not want
    // the old mask.
    match unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, mask, ptr::null_mut()) } {
        0 => Ok(()),
        errno => Err(Errno(errno)),
    }
}

fn members(set: &sigset_t) -> impl Iterator<Item = c_int> + '_ {
    (1..=libc::SIGRTMAX()).filter(move |&signal| is_member(set, signal))
}

fn is_member(set: &sigset_t, signal: c_int) -> bool {
    // SAFETY: `set` is a reference to an initialized `sigset_t`, which
    // `sigismember` only reads. It reports a number that is not a signal's as
    // an error.
    unsafe { libc::sigismember(set, signal) == 1 }
}

fn empty() -> sigset_t {
    // SAFETY: `sigset_t` is an array of integers, which may be zero.
    let mut set: sigset_t = unsafe { mem::zeroed() };
    // SAFETY: `set` is a local that `sigemptyset` may write one `sigset_t` to.
    unsafe { libc::sigemptyset(&mut set) };
    set
}

fn every() -> sigset_t {
    let mut set = empty();
    // SAFETY: `set` is a `sigset_t` of our own, initialized by `empty`.
    unsafe { libc::sigfillset(&mut set) };
    set
}

fn every_but(without: &sigset_t) -> sigset_t {
    let mut set = every();
    for signal in members(without) {
        // SAFETY: `set` is a `sigset_t` of our own, initialized by `every`, and
        // `signal` is a valid signal number, since `members` yields only
        // numbers from 1 to `SIGRTMAX`.
        unsafe { libc::sigdelset(&mut set, signal) };
    }
    set
}
