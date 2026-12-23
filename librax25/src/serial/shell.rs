// SPDX-License-Identifier: ISC

use libc::{c_char, c_int};
use rustix::fd::BorrowedFd;
use rustix::io::Errno;
use rustix::termios::{ControlModes, OptionalActions, Termios, tcgetattr, tcsetattr};

use super::Lock;
use crate::errno;
use crate::memory;

const LOCKS: &[u8] = b"/var/lock";
const TRUE: c_int = 1;
const FALSE: c_int = 0;

#[unsafe(no_mangle)]
pub extern "C" fn tty_raw(fd: c_int, handshake: c_int) -> c_int {
    true_if_ok(change(fd, |line| {
        line.make_raw();
        line.control_modes |= ControlModes::CREAD | ControlModes::CLOCAL;
        line.control_modes.set(ControlModes::CRTSCTS, handshake != 0);
        Ok(())
    }))
}

#[unsafe(no_mangle)]
pub extern "C" fn tty_speed(fd: c_int, speed: c_int) -> c_int {
    true_if_ok(change(fd, |line| match u32::try_from(speed) {
        Ok(speed) if speed != 0 => line.set_speed(speed),
        _ => Err(Errno::INVAL),
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tty_is_locked(line: *mut c_char) -> c_int {
    // SAFETY: The caller of `tty_is_locked` must pass null or a null-terminated
    // string, which is what `lock_of` needs.
    let lock = unsafe { lock_of(line) };
    if lock.is_ok_and(|lock| lock.is_held()) { TRUE } else { FALSE }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tty_lock(line: *mut c_char) -> c_int {
    // SAFETY: The caller of `tty_lock` must pass null or a null-terminated
    // string, which is what `lock_of` needs.
    let lock = unsafe { lock_of(line) };
    true_if_ok(lock.and_then(|lock| lock.take()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tty_unlock(line: *mut c_char) -> c_int {
    // SAFETY: The caller of `tty_unlock` must pass null or a null-terminated
    // string, which is what `lock_of` needs.
    let lock = unsafe { lock_of(line) };
    true_if_ok(lock.and_then(|lock| lock.remove()))
}

unsafe fn lock_of(line: *const c_char) -> Result<Lock, Errno> {
    // SAFETY: The caller of `lock_of` promises that `line` is null or a
    // null-terminated string. We are done with it before we return.
    let line = unsafe { memory::string(line) }.ok_or(Errno::FAULT)?;
    Lock::of(line, LOCKS)
}

fn change(fd: c_int, set: impl FnOnce(&mut Termios) -> Result<(), Errno>) -> Result<(), Errno> {
    if fd < 0 {
        return Err(Errno::BADF);
    }
    // SAFETY: `fd` is not -1, as we checked above. The program that called us
    // owns it and keeps it open during the call.
    let line = unsafe { BorrowedFd::borrow_raw(fd) };
    let mut settings = tcgetattr(line)?;
    set(&mut settings)?;
    tcsetattr(line, OptionalActions::Now, &settings)
}

fn true_if_ok(result: Result<(), Errno>) -> c_int {
    match result {
        Ok(()) => TRUE,
        Err(why) => {
            errno::Errno(why.raw_os_error()).set();
            FALSE
        }
    }
}
