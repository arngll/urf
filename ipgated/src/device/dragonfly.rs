// SPDX-License-Identifier: ISC

use std::io::{self, IoSlice, IoSliceMut};
use std::os::fd::OwnedFd;

use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use rustix::ioctl::{Opcode, Setter, Updater, opcode};
use rustix::net::{AddressFamily, SocketType};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use urf::interface::Name;

use super::{Kind, Mtu};
use crate::ethernet::Address;

const TUNSIFMODE: Opcode = opcode::write::<libc::c_int>(b't', 94);
const TUNSIFHEAD: Opcode = opcode::write::<libc::c_int>(b't', 96);
const SIOCSIFFLAGS: Opcode = opcode::write::<Ifreq>(b'i', 16);
const SIOCGIFFLAGS: Opcode = opcode::read_write::<Ifreq>(b'i', 17);
const SIOCSIFMTU: Opcode = opcode::write::<Ifreq>(b'i', 52);
const SIOCSIFLLADDR: Opcode = opcode::write::<Ifreq>(b'i', 60);
const SIOCIFDESTROY: Opcode = opcode::write::<Ifreq>(b'i', 121);
const SIOCIFCREATE: Opcode = opcode::read_write::<Ifreq>(b'i', 122);

const UNION: usize = 16;
const FAMILY: usize = size_of::<u32>();

#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct Ifreq {
    name: [u8; libc::IFNAMSIZ],
    union: [u8; UNION],
}

impl Ifreq {
    fn new(name: [u8; libc::IFNAMSIZ], value: &[u8]) -> Self {
        let mut union = [0; UNION];
        union[..value.len()].copy_from_slice(value);
        Self { name, union }
    }
}

fn named(name: &Name, kind: Kind) -> io::Result<[u8; libc::IFNAMSIZ]> {
    let prefix = match kind {
        Kind::Tun => "tun",
        Kind::Tap(_) => "tap",
    };
    let name = name.as_str();
    let unit = name.strip_prefix(prefix).and_then(|unit| unit.parse::<u16>().ok());
    if unit.is_none() {
        let why =
            format!("DragonFly BSD names its devices of this kind {prefix}0, {prefix}1 and so on");
        return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
    }
    let mut padded = [0; libc::IFNAMSIZ];
    padded[..name.len()].copy_from_slice(name.as_bytes());
    Ok(padded)
}

fn create(control: &OwnedFd, name: [u8; libc::IFNAMSIZ]) -> io::Result<()> {
    let mut request = Ifreq::new(name, &[]);
    // SAFETY: `SIOCIFCREATE` takes a `struct ifreq`, which `Ifreq` is laid out
    // as, and every value the kernel writes to one is a valid `Ifreq`.
    match unsafe { rustix::ioctl::ioctl(control, Updater::<SIOCIFCREATE, _>::new(&mut request)) } {
        Ok(()) | Err(Errno::EXIST) => Ok(()),
        Err(why) => Err(why.into()),
    }
}

struct Interface {
    control: OwnedFd,
    name: [u8; libc::IFNAMSIZ],
}

impl Interface {
    fn set_mtu(&self, mtu: u16) -> io::Result<()> {
        let request = Ifreq::new(self.name, &libc::c_int::from(mtu).to_ne_bytes());
        // SAFETY: `SIOCSIFMTU` takes a `struct ifreq`, which `Ifreq` is laid
        // out as, and the kernel only reads it.
        unsafe { rustix::ioctl::ioctl(&self.control, Setter::<SIOCSIFMTU, _>::new(request)) }?;
        Ok(())
    }

    fn set_hardware_address(&self, address: Address) -> io::Result<()> {
        let mut sockaddr = [0; UNION];
        sockaddr[0] = address.0.len() as u8;
        sockaddr[1] = libc::AF_LINK as u8;
        sockaddr[2..2 + address.0.len()].copy_from_slice(&address.0);
        let request = Ifreq::new(self.name, &sockaddr);
        // SAFETY: `SIOCSIFLLADDR` takes a `struct ifreq`, which `Ifreq` is laid
        // out as, and the kernel only reads it.
        unsafe { rustix::ioctl::ioctl(&self.control, Setter::<SIOCSIFLLADDR, _>::new(request)) }?;
        Ok(())
    }

    fn up(&self) -> io::Result<()> {
        let mut request = Ifreq::new(self.name, &[]);
        // SAFETY: `SIOCGIFFLAGS` takes a `struct ifreq`, which `Ifreq` is laid
        // out as, and every value the kernel writes to one is a valid `Ifreq`.
        unsafe {
            rustix::ioctl::ioctl(&self.control, Updater::<SIOCGIFFLAGS, _>::new(&mut request))
        }?;
        let up = (libc::IFF_UP as u16).to_ne_bytes();
        request.union[0] |= up[0];
        request.union[1] |= up[1];
        // SAFETY: `SIOCSIFFLAGS` takes a `struct ifreq`, which `Ifreq` is laid
        // out as, and the kernel only reads it.
        unsafe { rustix::ioctl::ioctl(&self.control, Setter::<SIOCSIFFLAGS, _>::new(request)) }?;
        Ok(())
    }
}

impl Drop for Interface {
    fn drop(&mut self) {
        let request = Ifreq::new(self.name, &[]);
        // SAFETY: `SIOCIFDESTROY` takes a `struct ifreq`, which `Ifreq` is laid
        // out as, and the kernel only reads it.
        let _ = unsafe {
            rustix::ioctl::ioctl(&self.control, Setter::<SIOCIFDESTROY, _>::new(request))
        };
    }
}

pub(super) struct Opened {
    device: AsyncFd<OwnedFd>,
    interface: Interface,
    kind: Kind,
}

pub(super) fn open(name: &Name, mtu: Mtu, kind: Kind) -> io::Result<Opened> {
    let named = named(name, kind)?;
    let control = rustix::net::socket(AddressFamily::INET, SocketType::DGRAM, None)?;
    create(&control, named)?;
    let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let device = rustix::fs::open(format!("/dev/{}", name.as_str()), flags, Mode::empty())?;
    // SAFETY: `device` is an open `OwnedFd` that we give to the `AsyncFd`, so
    // it stays open as long as the `AsyncFd` does and always names the same
    // device.
    let device = unsafe { AsyncFd::register(device) }.map_err(io::Error::from)?;
    let opened = Opened { device, interface: Interface { control, name: named }, kind };
    match kind {
        Kind::Tun => opened.carry_both_families()?,
        Kind::Tap(address) => opened.interface.set_hardware_address(address)?,
    }
    opened.interface.set_mtu(mtu.get())?;
    opened.interface.up()?;
    Ok(opened)
}

impl Opened {
    fn carry_both_families(&self) -> io::Result<()> {
        let device = self.device.get_ref();
        let mode = libc::IFF_BROADCAST | libc::IFF_MULTICAST;
        // SAFETY: `TUNSIFMODE` takes a pointer to an `int`, which is what
        // `Setter` passes for a `c_int`, and the kernel only reads it.
        unsafe { rustix::ioctl::ioctl(device, Setter::<TUNSIFMODE, libc::c_int>::new(mode)) }?;
        // SAFETY: `TUNSIFHEAD` takes a pointer to an `int`, which is what
        // `Setter` passes for a `c_int`, and the kernel only reads it.
        unsafe { rustix::ioctl::ioctl(device, Setter::<TUNSIFHEAD, libc::c_int>::new(1)) }?;
        Ok(())
    }

    pub(super) async fn recv(&self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.device.async_io(Interest::READABLE, |device| match self.kind {
            Kind::Tap(_) => Ok(rustix::io::read(device, &mut *buffer)?),
            Kind::Tun => {
                let mut family = [0; FAMILY];
                let mut parts = [IoSliceMut::new(&mut family), IoSliceMut::new(buffer)];
                let length = rustix::io::readv(device, &mut parts)?;
                Ok(length.saturating_sub(FAMILY))
            }
        });
        read.await
    }

    pub(super) async fn send(&self, packet: &[u8]) -> io::Result<usize> {
        let written = self.device.async_io(Interest::WRITABLE, |device| match self.kind {
            Kind::Tap(_) => Ok(rustix::io::write(device, packet)?),
            Kind::Tun => {
                let family = family_of(packet)?.to_be_bytes();
                let parts = [IoSlice::new(&family), IoSlice::new(packet)];
                Ok(rustix::io::writev(device, &parts)?)
            }
        });
        written.await
    }

    pub(super) fn set_mtu(&self, mtu: u16) -> io::Result<()> {
        self.interface.set_mtu(mtu)
    }
}

fn family_of(packet: &[u8]) -> Result<u32, Errno> {
    match packet.first().map(|first| first >> 4) {
        Some(4) => Ok(libc::AF_INET.cast_unsigned()),
        Some(6) => Ok(libc::AF_INET6.cast_unsigned()),
        _ => Err(Errno::AFNOSUPPORT),
    }
}
