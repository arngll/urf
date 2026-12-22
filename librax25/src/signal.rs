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
        unsafe { ManuallyDrop::drop(&mut self.pending) };
        let _ = set_mask(&self.program);
    }
}

fn readable_while_pending(signals: &sigset_t) -> Result<Descriptor, Errno> {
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
    if unsafe { libc::sigpending(&mut pending) } < 0 {
        return Err(Errno::last());
    }
    let mut among = empty();
    for signal in members(&pending).filter(|&signal| is_member(deliverable, signal)) {
        unsafe { libc::sigaddset(&mut among, signal) };
    }
    Ok(among)
}

fn first_handler(pending: &sigset_t) -> Result<Option<Handler>, Errno> {
    for signal in members(pending) {
        let mut action: libc::sigaction = unsafe { mem::zeroed() };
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
    match unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, ptr::null(), &mut mask) } {
        0 => Ok(mask),
        errno => Err(Errno(errno)),
    }
}

fn set_mask(mask: &sigset_t) -> Result<(), Errno> {
    match unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, mask, ptr::null_mut()) } {
        0 => Ok(()),
        errno => Err(Errno(errno)),
    }
}

fn members(set: &sigset_t) -> impl Iterator<Item = c_int> + '_ {
    (1..=libc::SIGRTMAX()).filter(move |&signal| is_member(set, signal))
}

fn is_member(set: &sigset_t, signal: c_int) -> bool {
    unsafe { libc::sigismember(set, signal) == 1 }
}

fn empty() -> sigset_t {
    let mut set: sigset_t = unsafe { mem::zeroed() };
    unsafe { libc::sigemptyset(&mut set) };
    set
}

fn every() -> sigset_t {
    let mut set = empty();
    unsafe { libc::sigfillset(&mut set) };
    set
}

fn every_but(without: &sigset_t) -> sigset_t {
    let mut set = every();
    for signal in members(without) {
        unsafe { libc::sigdelset(&mut set, signal) };
    }
    set
}
