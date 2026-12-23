// SPDX-License-Identifier: ISC

use std::mem;

use libc::{c_int, sigset_t};

#[cfg(test)]
mod tests;

pub(super) fn members(set: &sigset_t) -> impl Iterator<Item = c_int> + '_ {
    (1..=libc::SIGRTMAX()).filter(move |&signal| is_member(set, signal))
}

fn is_member(set: &sigset_t, signal: c_int) -> bool {
    // SAFETY: `set` is a reference to an initialized `sigset_t`, which
    // `sigismember` only reads. It reports a number that is not a signal's as
    // an error.
    unsafe { libc::sigismember(set, signal) == 1 }
}

pub(super) fn empty() -> sigset_t {
    // SAFETY: `sigset_t` is an array of integers, which may be zero.
    let mut set: sigset_t = unsafe { mem::zeroed() };
    // SAFETY: `set` is a local that `sigemptyset` may write one `sigset_t` to.
    unsafe { libc::sigemptyset(&mut set) };
    set
}

pub(super) fn of(signals: impl IntoIterator<Item = c_int>) -> sigset_t {
    let mut set = empty();
    for signal in signals {
        // SAFETY: `set` is a `sigset_t` of our own, initialized by `empty`.
        // `sigaddset` reports a number that is not a signal's as an error.
        unsafe { libc::sigaddset(&mut set, signal) };
    }
    set
}

pub(super) fn common(one: &sigset_t, other: &sigset_t) -> sigset_t {
    of(members(one).filter(|&signal| is_member(other, signal)))
}

pub(super) fn every() -> sigset_t {
    let mut set = empty();
    // SAFETY: `set` is a `sigset_t` of our own, initialized by `empty`.
    unsafe { libc::sigfillset(&mut set) };
    set
}

pub(super) fn every_but(without: &sigset_t) -> sigset_t {
    let mut set = every();
    for signal in members(without) {
        // SAFETY: `set` is a `sigset_t` of our own, initialized by `every`, and
        // `signal` is a valid signal number, since `members` yields only
        // numbers from 1 to `SIGRTMAX`.
        unsafe { libc::sigdelset(&mut set, signal) };
    }
    set
}
