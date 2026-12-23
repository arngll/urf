// SPDX-License-Identifier: ISC

use std::ffi::CStr;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::process::Command;

use libc::c_int;
use tun_rs::AsyncDevice;
use urf::types::interface::Name;

use super::{Kind, Mtu};
use crate::ethernet::Address;

const IFCONFIG: &str = "/sbin/ifconfig";
const TAP: &CStr = c"/dev/tap";
const UDP: &CStr = c"/dev/udp";
const IP: &CStr = c"ip";
const ARP: &CStr = c"arp";

const STR: c_int = (b'S' as c_int) << 8;
const I_PUSH: c_int = STR | 0o2;
const I_POP: c_int = STR | 0o3;
const I_SRDOPT: c_int = STR | 0o6;
const I_STR: c_int = STR | 0o10;
const I_PLINK: c_int = STR | 0o26;
const I_PUNLINK: c_int = STR | 0o27;
const RMSGD: c_int = 1;
const TUNNEWPPA: c_int = ((b'T' as c_int) << 16) | 1;

const SIOCGLIFFLAGS: c_int = 0xC078_6975_u32.cast_signed();
const SIOCSLIFNAME: c_int = 0xC078_6981_u32.cast_signed();
const SIOCSLIFMUXID: c_int = 0x8078_6984_u32.cast_signed();

const LIFREQ: usize = 376;
const LIFREQ_NAME: usize = 32;
const PPA: usize = 32;
const IP_MUXID: usize = 40;
const ARP_MUXID: usize = 44;

#[repr(C, align(8))]
struct Lifreq([u8; LIFREQ]);

#[repr(C)]
struct Strioctl {
    command: c_int,
    timeout: c_int,
    length: c_int,
    data: *mut libc::c_void,
}

impl Lifreq {
    fn empty() -> Self {
        Self([0; LIFREQ])
    }

    fn name(&mut self, name: &str) -> io::Result<()> {
        if name.len() >= LIFREQ_NAME {
            return Err(refused("the device's name is too long"));
        }
        self.0[..LIFREQ_NAME].fill(0);
        self.0[..name.len()].copy_from_slice(name.as_bytes());
        Ok(())
    }

    fn put(&mut self, at: usize, value: c_int) {
        self.0[at..at + size_of::<c_int>()].copy_from_slice(&value.to_ne_bytes());
    }
}

fn refused(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, why)
}

fn done(result: c_int) -> io::Result<c_int> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(result) }
}

fn stream(path: &CStr) -> io::Result<OwnedFd> {
    // SAFETY: `path` is a `CStr`, so it is null-terminated. The flags do not
    // create a file, so `open` reads no mode argument.
    let fd = done(unsafe { libc::open(path.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) })?;
    // SAFETY: `fd` was opened just above and nothing else has it, so the
    // `OwnedFd` may own it.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn push(stream: &OwnedFd, module: &CStr) -> io::Result<()> {
    // SAFETY: `I_PUSH` takes the null-terminated name of a module, and `module`
    // is a `CStr`. The system only reads it.
    done(unsafe { libc::ioctl(stream.as_raw_fd(), I_PUSH, module.as_ptr()) }).map(drop)
}

fn link(under: &OwnedFd, stream: &OwnedFd) -> io::Result<c_int> {
    // SAFETY: `I_PLINK` takes an open stream's descriptor as an `int`, and
    // `stream` stays open during the call.
    done(unsafe { libc::ioctl(under.as_raw_fd(), I_PLINK, stream.as_raw_fd()) })
}

unsafe fn ask(stream: &OwnedFd, command: c_int, request: &mut Lifreq) -> io::Result<()> {
    let request = std::ptr::from_mut(request);
    // SAFETY: The caller of `ask` promises that `command` takes a pointer to a
    // `struct lifreq`. `Lifreq` has the size and the alignment of one, and we
    // have borrowed it mutably.
    done(unsafe { libc::ioctl(stream.as_raw_fd(), command, request) }).map(drop)
}

unsafe fn tell<T>(stream: &OwnedFd, command: c_int, data: &mut T) -> io::Result<c_int> {
    let length = size_of::<T>().try_into().map_err(io::Error::other)?;
    let data = std::ptr::from_mut(data).cast();
    let mut told = Strioctl { command, timeout: 0, length, data };
    // SAFETY: `told` is a local laid out as a `struct strioctl`. It names
    // `data`, which we have borrowed mutably, and its size. The caller of
    // `tell` promises that `command` takes a `T`.
    done(unsafe { libc::ioctl(stream.as_raw_fd(), I_STR, std::ptr::from_mut(&mut told)) })
}

fn written(address: Address) -> String {
    address.0.map(|octet| format!("{octet:x}")).join(":")
}

fn ifconfig(arguments: &[&str]) -> io::Result<()> {
    let status = Command::new(IFCONFIG).args(arguments).status()?;
    if status.success() {
        return Ok(());
    }
    Err(io::Error::other(format!("{IFCONFIG} {}: {status}", arguments.join(" "))))
}

fn holds(arguments: &[&str]) -> bool {
    Command::new(IFCONFIG).args(arguments).output().is_ok_and(|shown| shown.status.success())
}

struct Linked {
    under: OwnedFd,
    muxids: Vec<c_int>,
}

impl Linked {
    fn link(&mut self, stream: &OwnedFd) -> io::Result<c_int> {
        let muxid = link(&self.under, stream)?;
        self.muxids.push(muxid);
        Ok(muxid)
    }
}

impl Drop for Linked {
    fn drop(&mut self) {
        for muxid in self.muxids.iter().rev() {
            // SAFETY: `I_PUNLINK` takes a multiplexer ID as an `int` and no
            // pointer. The ID is one that `I_PLINK` returned for this stream.
            let _ = done(unsafe { libc::ioctl(self.under.as_raw_fd(), I_PUNLINK, *muxid) });
        }
    }
}

struct Tap {
    name: String,
    _linked: Linked,
}

impl Tap {
    fn open(name: &str, address: Address) -> io::Result<(OwnedFd, Self)> {
        let unit: c_int = name
            .strip_prefix("tap")
            .and_then(|unit| unit.parse().ok())
            .ok_or_else(|| refused("illumos names its TAP devices tap0, tap1 and so on"))?;
        let frames = stream(TAP)?;
        let mut asked = unit;
        // SAFETY: `TUNNEWPPA` takes an `int`, the number of the device.
        if unsafe { tell(&frames, TUNNEWPPA, &mut asked) }? != unit {
            return Err(refused("a device of that name is in use"));
        }
        unplumb(name);
        let linked = plumbed(name, unit)?;
        // SAFETY: `I_SRDOPT` takes the read mode as an `int` and no pointer.
        done(unsafe { libc::ioctl(frames.as_raw_fd(), I_SRDOPT, RMSGD) })?;
        ifconfig(&[name, "ether", &written(address)])?;
        Ok((frames, Self { name: name.to_owned(), _linked: linked }))
    }

    fn set_mtu(&self, mtu: u16) -> io::Result<()> {
        let mtu = mtu.to_string();
        ifconfig(&[&self.name, "inet", "mtu", &mtu])?;
        if holds(&[&self.name, "inet6"]) {
            ifconfig(&[&self.name, "inet6", "mtu", &mtu])?;
        }
        Ok(())
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        holds(&[&self.name, "inet6", "unplumb"]);
    }
}

fn unplumb(name: &str) {
    for family in ["inet6", "inet"] {
        holds(&[name, family, "unplumb"]);
    }
}

fn ip_stream(name: &str, unit: c_int) -> io::Result<(OwnedFd, Lifreq)> {
    let mut named = Lifreq::empty();
    let ip = stream(TAP)?;
    push(&ip, IP)?;
    // SAFETY: `SIOCGLIFFLAGS` takes a pointer to a `struct lifreq`.
    unsafe { ask(&ip, SIOCGLIFFLAGS, &mut named) }?;
    named.name(name)?;
    named.put(PPA, unit);
    // SAFETY: `SIOCSLIFNAME` takes a pointer to a `struct lifreq`.
    unsafe { ask(&ip, SIOCSLIFNAME, &mut named) }?;
    // SAFETY: `SIOCGLIFFLAGS` takes a pointer to a `struct lifreq`.
    unsafe { ask(&ip, SIOCGLIFFLAGS, &mut named) }?;
    push(&ip, ARP)?;
    Ok((ip, named))
}

fn arp_stream(mut named: Lifreq) -> io::Result<OwnedFd> {
    let arp = stream(TAP)?;
    push(&arp, ARP)?;
    // SAFETY: `SIOCSLIFNAME` takes a `struct lifreq`.
    unsafe { tell(&arp, SIOCSLIFNAME, &mut named) }?;
    Ok(arp)
}

fn beneath_udp() -> io::Result<Linked> {
    let under = stream(UDP)?;
    // SAFETY: `I_POP` takes no pointer. Its argument is not used and is 0.
    done(unsafe { libc::ioctl(under.as_raw_fd(), I_POP, 0) })?;
    push(&under, ARP)?;
    Ok(Linked { under, muxids: Vec::new() })
}

fn plumbed(name: &str, unit: c_int) -> io::Result<Linked> {
    let (ip, named) = ip_stream(name, unit)?;
    let arp = arp_stream(named)?;
    let mut linked = beneath_udp()?;
    let mut joined = Lifreq::empty();
    joined.name(name)?;
    joined.put(IP_MUXID, linked.link(&ip)?);
    joined.put(ARP_MUXID, linked.link(&arp)?);
    // SAFETY: `SIOCSLIFMUXID` takes a pointer to a `struct lifreq`.
    unsafe { ask(&linked.under, SIOCSLIFMUXID, &mut joined) }?;
    Ok(linked)
}

pub(super) struct Opened {
    device: AsyncDevice,
    tap: Option<Tap>,
}

impl Opened {
    pub(super) fn open(name: &Name, mtu: Mtu, kind: Kind) -> io::Result<Self> {
        let Kind::Tap(address) = kind else {
            let builder = tun_rs::DeviceBuilder::new().name(name.as_str()).mtu(mtu.get());
            return Ok(Self { device: builder.enable(true).build_async()?, tap: None });
        };
        let (frames, tap) = Tap::open(name.as_str(), address)?;
        tap.set_mtu(mtu.get())?;
        // SAFETY: `frames` is an open TAP device that we own, and `into_raw_fd`
        // hands that ownership to the `AsyncDevice`.
        let device = unsafe { AsyncDevice::from_fd(frames.into_raw_fd()) }?;
        Ok(Self { device, tap: Some(tap) })
    }

    pub(super) async fn recv(&self, buffer: &mut [u8]) -> io::Result<usize> {
        self.device.recv(buffer).await
    }

    pub(super) async fn send(&self, packet: &[u8]) -> io::Result<usize> {
        self.device.send(packet).await
    }

    pub(super) fn set_mtu(&self, mtu: u16) -> io::Result<()> {
        match &self.tap {
            Some(tap) => tap.set_mtu(mtu),
            None => self.device.set_mtu(mtu),
        }
    }
}
