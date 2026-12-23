// SPDX-License-Identifier: ISC

use std::ffi::CStr;

use libc::{
    c_char, c_int, c_uchar, c_uint, c_void, size_t, sockaddr, socklen_t, ssize_t, timespec,
};

use super::{Monitor, ONE_FRAME_PER_READ, ready};
use crate::errno::{Errno, returned};
use crate::field::text;
use crate::kernel::{self, Descriptor};
use crate::memory;
use crate::ports::ax25::shell::port_named;
use crate::receive::recvfrom;
use crate::socket::{bind, socket};

const SOCK_PACKET: c_int = 10;
const EVERY_PAYLOAD: c_uchar = 0x03;
const MILLISECONDS_PER_SECOND: c_int = 1_000;
const NANOSECONDS_PER_MILLISECOND: c_int = 1_000_000;

#[unsafe(no_mangle)]
pub extern "C" fn axmon_framed(_: c_int) -> c_int {
    ONE_FRAME_PER_READ
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axmon_open(
    protocol: c_int,
    port: *const c_char,
    monitor: *mut Monitor,
) -> c_int {
    // SAFETY: The caller of `axmon_open` must pass what `axmon_open_mask`
    // needs, and we pass all of it on unchanged.
    unsafe { axmon_open_mask(protocol, port, EVERY_PAYLOAD, monitor) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axmon_open_mask(
    protocol: c_int,
    port: *const c_char,
    _: c_uchar,
    monitor: *mut Monitor,
) -> c_int {
    if monitor.is_null() {
        return returned(Err(Errno(libc::EFAULT)));
    }
    // SAFETY: The caller of `axmon_open_mask` must pass a `port` that is null
    // or a null-terminated string. We are done with it before we return.
    let opened = packet_socket(protocol, unsafe { memory::string(port) }.unwrap_or_default());
    let filled = match &opened {
        Ok(socket) => Monitor::of_packet_socket(socket.raw()),
        Err(_) => Monitor::EMPTY,
    };
    // SAFETY: `monitor` is not null, as we checked above, and the caller of
    // `axmon_open_mask` must pass a structure we may write.
    unsafe { monitor.write(filled) };
    returned(opened.map(|_| 0))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axmon_poll(
    monitor: *mut Monitor,
    timeout: c_int,
    ready_sources: *mut c_uint,
) -> c_int {
    // SAFETY: The caller of `axmon_poll` must pass null or a structure that
    // `axmon_open` filled, and nothing else may use it during the call.
    let Some(monitor) = (unsafe { monitor.as_ref() }) else {
        return returned(Err(Errno(libc::EFAULT)));
    };
    if monitor.alive() == 0 {
        return returned(Err(Errno(libc::ENOTCONN)));
    }
    let mut polled = monitor.polled();
    let mut left = time_of(timeout);
    let count = kernel::ppoll(&mut polled, left.as_mut());
    if count >= 0 && !ready_sources.is_null() {
        // SAFETY: `ready_sources` is not null, as we checked above, and the
        // caller of `axmon_poll` must pass an integer we may write.
        unsafe { ready_sources.write(ready(&polled)) };
    }
    count
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axmon_alive(monitor: *const Monitor) -> c_int {
    // SAFETY: The caller of `axmon_alive` must pass null or a structure that
    // `axmon_open` filled.
    unsafe { monitor.as_ref() }.map_or(0, Monitor::alive)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axmon_source_name(monitor: *const Monitor, index: c_int) -> *const c_char {
    // SAFETY: The caller of `axmon_source_name` must pass null or a structure
    // that `axmon_open` filled.
    let monitor = unsafe { monitor.as_ref() }.unwrap_or(&Monitor::EMPTY);
    monitor.source_name(index).as_ptr()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axmon_retire(monitor: *mut Monitor, index: c_int) -> c_int {
    // SAFETY: The caller of `axmon_retire` must pass null or a structure that
    // `axmon_open` filled, and nothing else may use it during the call.
    let Some(monitor) = (unsafe { monitor.as_mut() }) else { return 0 };
    close(monitor.retire(index));
    monitor.alive()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axmon_close(monitor: *mut Monitor) {
    // SAFETY: The caller of `axmon_close` must pass null or a structure that
    // `axmon_open` filled, and nothing else may use it during the call.
    let Some(monitor) = (unsafe { monitor.as_mut() }) else { return };
    for index in 0..monitor.polled().len() {
        close(monitor.retire(index as c_int));
    }
    *monitor = Monitor::EMPTY;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axmon_read(
    fd: c_int,
    framed: c_int,
    buffer: *mut c_void,
    room: size_t,
    address: *mut sockaddr,
    address_length: *mut socklen_t,
) -> ssize_t {
    if framed != ONE_FRAME_PER_READ {
        return returned(Err(Errno(libc::EINVAL)));
    }
    // SAFETY: The caller of `axmon_read` must pass a `buffer` that is valid for
    // writes of `room` octets, and an `address` that is null or valid for
    // writes of `*address_length`, as `recvfrom` needs.
    let received = unsafe { recvfrom(fd, buffer, room, libc::MSG_TRUNC, address, address_length) };
    match usize::try_from(received) {
        Ok(0) => {
            Errno(0).set();
            0
        }
        Ok(length) if length > room => returned(Err(Errno(libc::E2BIG))),
        _ => received,
    }
}

fn packet_socket(protocol: c_int, port: &[u8]) -> Result<Descriptor, Errno> {
    let device = if port.is_empty() { None } else { Some(device_of(port)?) };
    // SAFETY: `socket` takes three integers and no pointer.
    let fd = unsafe { socket(libc::AF_PACKET, SOCK_PACKET, protocol) };
    if fd < 0 {
        return Err(match Errno::last() {
            Errno(libc::EAFNOSUPPORT) => Errno(libc::ENXIO),
            errno => errno,
        });
    }
    let socket = Descriptor::new(fd);
    if let Some(device) = device
        && let Err(errno) = narrow(&socket, device)
    {
        socket.close();
        return Err(errno);
    }
    Ok(socket)
}

fn device_of(port: &[u8]) -> Result<&'static CStr, Errno> {
    let port = port_named(port).ok_or(Errno(libc::EINVAL))?;
    if !port.has_interface() {
        return Err(Errno(libc::ENXIO));
    }
    port.device().ok_or(Errno(libc::ENXIO))
}

fn narrow(socket: &Descriptor, device: &CStr) -> Result<(), Errno> {
    let name = text(device.to_bytes());
    let address = sockaddr { sa_family: libc::AF_PACKET as _, sa_data: name };
    // SAFETY: `address` is a local `sockaddr`, passed with its own size.
    let bound =
        unsafe { bind(socket.raw(), &raw const address, size_of::<sockaddr>() as socklen_t) };
    if bound < 0 { Err(Errno::last()) } else { Ok(()) }
}

fn time_of(milliseconds: c_int) -> Option<timespec> {
    if milliseconds < 0 {
        return None;
    }
    Some(timespec {
        tv_sec: (milliseconds / MILLISECONDS_PER_SECOND).into(),
        tv_nsec: (milliseconds % MILLISECONDS_PER_SECOND * NANOSECONDS_PER_MILLISECOND).into(),
    })
}

fn close(source: Option<c_int>) {
    if let Some(fd) = source {
        Descriptor::new(fd).close();
    }
}
