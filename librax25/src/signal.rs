// SPDX-License-Identifier: ISC

use std::{mem, ptr};

use libc::{c_int, pollfd, sigset_t};

use crate::errno::Errno;
use crate::kernel::{self, Descriptor};

pub(crate) struct Blocked {
    program: sigset_t,
}

pub(crate) enum Handler {
    Restarting,
    Interrupting,
}

pub(crate) enum Wait {
    Readable,
    Signalled(Handler),
}

enum Ready {
    Answer,
    Signal,
}

impl Blocked {
    pub(crate) fn all() -> Result<Self, Errno> {
        let mut program = empty();
        set_mask(&every(), Some(&mut program))?;
        Ok(Self { program })
    }

    pub(crate) fn until_readable(&self, fd: c_int) -> Result<Wait, Errno> {
        let deliverable = self.deliverable();
        let signals = readable_while_pending(&deliverable)?;
        while let Ready::Signal = ready(fd, &signals)? {
            if let Some(handler) = act_on_pending(&deliverable)? {
                return Ok(Wait::Signalled(handler));
            }
        }
        Ok(Wait::Readable)
    }

    fn deliverable(&self) -> sigset_t {
        let mut deliverable = every();
        for signal in members(&self.program) {
            unsafe { libc::sigdelset(&mut deliverable, signal) };
        }
        deliverable
    }
}

impl Drop for Blocked {
    fn drop(&mut self) {
        let _ = set_mask(&self.program, None);
    }
}

fn readable_while_pending(signals: &sigset_t) -> Result<Descriptor, Errno> {
    let fd = unsafe { libc::signalfd(-1, signals, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK) };
    if fd < 0 {
        return Err(Errno::last());
    }
    Ok(Descriptor::new(fd))
}

fn ready(fd: c_int, signals: &Descriptor) -> Result<Ready, Errno> {
    let mut polled = [
        pollfd { fd, events: libc::POLLIN, revents: 0 },
        pollfd { fd: signals.raw(), events: libc::POLLIN, revents: 0 },
    ];
    while kernel::ppoll(&mut polled) < 0 {
        let errno = Errno::last();
        if errno != Errno(libc::EINTR) {
            return Err(errno);
        }
    }
    let [answer, _] = polled;
    if answer.revents != 0 { Ok(Ready::Answer) } else { Ok(Ready::Signal) }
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
    let mut others = every();
    for signal in members(pending) {
        unsafe { libc::sigdelset(&mut others, signal) };
    }
    set_mask(&others, None)?;
    set_mask(&every(), None)
}

fn set_mask(mask: &sigset_t, previous: Option<&mut sigset_t>) -> Result<(), Errno> {
    let previous = previous.map_or(ptr::null_mut(), ptr::from_mut);
    match unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, mask, previous) } {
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
