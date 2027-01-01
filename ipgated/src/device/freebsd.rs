// SPDX-License-Identifier: ISC

use std::io;
use std::os::fd::IntoRawFd;

use rustix::fs::{Mode, OFlags};
use rustix::ioctl::{Opcode, Setter, opcode};
use tun_rs::AsyncDevice;
use urf::interface::Name;

use super::{Kind, Mtu};

const TUNSIFMODE: Opcode = opcode::write::<libc::c_int>(b't', 94);
const TUNSTRANSIENT: Opcode = opcode::write::<libc::c_int>(b't', 98);

pub(super) type Opened = AsyncDevice;

pub(super) fn open(name: &Name, mtu: Mtu, kind: Kind) -> io::Result<Opened> {
    let path = match kind {
        Kind::Tun => c"/dev/tun",
        Kind::Tap(_) => c"/dev/tap",
    };
    let opened = rustix::fs::open(path, OFlags::RDWR | OFlags::CLOEXEC, Mode::empty())?;
    // SAFETY: `TUNSTRANSIENT` takes a pointer to an `int`, which is what
    // `Setter` passes for a `c_int`, and the kernel only reads it. `opened` is
    // an open TUN or TAP device, and the request is for both.
    unsafe { rustix::ioctl::ioctl(&opened, Setter::<TUNSTRANSIENT, libc::c_int>::new(1)) }?;
    if kind == Kind::Tun {
        // SAFETY: `TUNSIFMODE` takes a pointer to an `int`, which is what
        // `Setter` passes for a `c_int`, and the kernel only reads it. `opened`
        // is an open TUN device, which is what the request is for.
        unsafe {
            let mode = libc::IFF_BROADCAST | libc::IFF_MULTICAST;
            rustix::ioctl::ioctl(&opened, Setter::<TUNSIFMODE, libc::c_int>::new(mode))
        }?;
    }
    // SAFETY: `opened` is an open TUN or TAP device that nothing else holds,
    // and `into_raw_fd` gives it up to the `AsyncDevice`.
    let device = unsafe { AsyncDevice::from_fd(opened.into_raw_fd()) }?;
    device.set_name(name.as_str())?;
    if let Kind::Tap(address) = kind {
        device.set_mac_address(address.0)?;
    }
    device.set_mtu(mtu.get())?;
    device.enabled(true)?;
    Ok(device)
}
