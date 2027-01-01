// SPDX-License-Identifier: ISC

use std::ffi::{CStr, CString};
use std::io;
use std::marker::PhantomData;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::ops::{ControlFlow, Range};
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicI32, Ordering};
#[cfg(target_os = "dragonfly")]
use std::time::Duration;

use rustix::net::{AddressFamily, SocketType};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use urf::interface::Name;

use super::{Address, Change, Family, Kernel};
use crate::fib;

const LINK_LOCAL_PREFIX: u8 = 64;
const LINK_LOCAL_MASK: Ipv6Addr = Ipv6Addr::from_bits(u128::MAX << (128 - LINK_LOCAL_PREFIX));
#[cfg(any(
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "illumos"
))]
const RETRANS_MS: u32 = 5000;
const MESSAGE: usize = 4096;
#[cfg(target_os = "dragonfly")]
const ROUTE_GOES_WITHIN: Duration = Duration::from_secs(3);
#[cfg(target_os = "dragonfly")]
const BETWEEN_LOOKUPS: Duration = Duration::from_millis(50);

const LENGTH: usize = 0;
const VERSION: usize = 2;
const TYPE: usize = 3;
const ADDRS: usize = 12;

const RTM_ADD: u8 = 0x1;
const RTM_DELETE: u8 = 0x2;
const RTM_CHANGE: u8 = 0x3;
const RTM_GET: u8 = 0x4;
#[cfg(not(target_os = "netbsd"))]
const RTM_NEWADDR: u8 = 0xc;
#[cfg(not(target_os = "netbsd"))]
const RTM_DELADDR: u8 = 0xd;
#[cfg(target_os = "netbsd")]
const RTM_NEWADDR: u8 = 0x16;
#[cfg(target_os = "netbsd")]
const RTM_DELADDR: u8 = 0x17;
const RTA_DST: i32 = 0x1;
const RTA_GATEWAY: i32 = 0x2;
#[cfg(target_os = "illumos")]
const RTA_NETMASK: i32 = 0x4;
const RTF_UP: i32 = 0x1;
const RTF_GATEWAY: i32 = 0x2;
#[cfg(target_os = "illumos")]
const RTF_STATIC: i32 = 0x800;

const SOCKADDR_IN: usize = 16;
const IN_ADDRESS: Range<usize> = 4..8;
const IN6_ADDRESS: Range<usize> = 8..24;

const LOGICAL: bool = cfg!(target_os = "illumos");

#[cfg(target_os = "dragonfly")]
mod rtm {
    pub(super) const VERSION: u8 = 7;
    pub(super) const FLAGS: usize = 8;
    pub(super) const PID: usize = 16;
    pub(super) const SEQ: usize = 20;
    pub(super) const ERRNO: usize = 24;
    pub(super) const HEADER: usize = 152;
    pub(super) const HDRLEN: Option<usize> = None;
    pub(super) const ALIGN: usize = size_of::<libc::c_long>();
}

#[cfg(target_os = "freebsd")]
mod rtm {
    pub(super) const VERSION: u8 = 5;
    pub(super) const FLAGS: usize = 8;
    pub(super) const PID: usize = 16;
    pub(super) const SEQ: usize = 20;
    pub(super) const ERRNO: usize = 24;
    pub(super) const HEADER: usize = 32 + 15 * size_of::<libc::c_ulong>();
    pub(super) const HDRLEN: Option<usize> = None;
    pub(super) const ALIGN: usize = size_of::<libc::c_long>();
}

#[cfg(target_os = "netbsd")]
mod rtm {
    pub(super) const VERSION: u8 = 4;
    pub(super) const FLAGS: usize = 8;
    pub(super) const PID: usize = 16;
    pub(super) const SEQ: usize = 20;
    pub(super) const ERRNO: usize = 24;
    pub(super) const HEADER: usize = 120;
    pub(super) const HDRLEN: Option<usize> = None;
    pub(super) const ALIGN: usize = size_of::<u64>();
}

#[cfg(target_os = "openbsd")]
mod rtm {
    pub(super) const VERSION: u8 = 5;
    pub(super) const TABLE: usize = 8;
    pub(super) const FLAGS: usize = 16;
    pub(super) const PID: usize = 24;
    pub(super) const SEQ: usize = 28;
    pub(super) const ERRNO: usize = 32;
    pub(super) const HEADER: usize = 96;
    pub(super) const HDRLEN: Option<usize> = Some(4);
    pub(super) const ALIGN: usize = size_of::<libc::c_long>();
}

#[cfg(target_os = "macos")]
mod rtm {
    pub(super) const VERSION: u8 = 5;
    pub(super) const FLAGS: usize = 8;
    pub(super) const PID: usize = 16;
    pub(super) const SEQ: usize = 20;
    pub(super) const ERRNO: usize = 24;
    pub(super) const HEADER: usize = size_of::<libc::rt_msghdr>();
    pub(super) const HDRLEN: Option<usize> = None;
    pub(super) const ALIGN: usize = size_of::<u32>();
}

#[cfg(target_os = "illumos")]
mod rtm {
    pub(super) const VERSION: u8 = 3;
    pub(super) const FLAGS: usize = 8;
    pub(super) const PID: usize = 16;
    pub(super) const SEQ: usize = 20;
    pub(super) const ERRNO: usize = 24;
    pub(super) const HEADER: usize = 76;
    pub(super) const HDRLEN: Option<usize> = None;
}

#[cfg(not(target_os = "illumos"))]
mod sa {
    pub(super) const IN6: usize = 28;
    pub(super) const SCOPE_EMBEDDED: bool = true;

    pub(super) fn family(sockaddr: &[u8]) -> Option<i32> {
        sockaddr.get(1).map(|&family| i32::from(family))
    }

    pub(super) fn span(sockaddr: &[u8]) -> Option<usize> {
        sockaddr.first().map(|&length| padded(usize::from(length)))
    }

    pub(super) const fn padded(length: usize) -> usize {
        match length {
            0 => super::rtm::ALIGN,
            _ => 1 + ((length - 1) | (super::rtm::ALIGN - 1)),
        }
    }

    pub(super) fn head(family: i32, length: usize) -> [u8; 2] {
        [length as u8, family as u8]
    }

    pub(super) fn scope(sockaddr: &mut [u8], index: u32) {
        if let (Ok(index), Some(at)) = (u16::try_from(index), sockaddr.get_mut(10..12)) {
            at.copy_from_slice(&index.to_be_bytes());
        }
    }

    pub(super) unsafe fn length(sockaddr: *const libc::sockaddr, _family: i32) -> usize {
        // SAFETY: The caller of `length` promises that `sockaddr` points to a
        // socket address. On these systems the first octet of one is its
        // length.
        usize::from(unsafe { sockaddr.cast::<u8>().read() })
    }
}

#[cfg(target_os = "illumos")]
mod sa {
    pub(super) const IN6: usize = size_of::<libc::sockaddr_in6>();
    pub(super) const SCOPE_EMBEDDED: bool = false;

    pub(super) fn family(sockaddr: &[u8]) -> Option<i32> {
        super::field::<2>(sockaddr, 0).map(|family| i32::from(u16::from_ne_bytes(family)))
    }

    pub(super) fn span(sockaddr: &[u8]) -> Option<usize> {
        family(sockaddr).map(size)
    }

    pub(super) const fn padded(length: usize) -> usize {
        length
    }

    pub(super) fn head(family: i32, _length: usize) -> [u8; 2] {
        (family as u16).to_ne_bytes()
    }

    pub(super) fn scope(sockaddr: &mut [u8], index: u32) {
        if let Some(at) = sockaddr.get_mut(24..28) {
            at.copy_from_slice(&index.to_ne_bytes());
        }
    }

    pub(super) fn length(_sockaddr: *const libc::sockaddr, family: i32) -> usize {
        size(family)
    }

    fn size(family: i32) -> usize {
        match family {
            libc::AF_INET => size_of::<libc::sockaddr_in>(),
            libc::AF_INET6 => size_of::<libc::sockaddr_in6>(),
            libc::AF_LINK => size_of::<libc::sockaddr_dl>(),
            _ => size_of::<libc::sockaddr>(),
        }
    }
}

#[cfg(not(target_os = "illumos"))]
type RequestNumber = libc::c_ulong;
#[cfg(target_os = "illumos")]
type RequestNumber = libc::c_int;

struct Request<T> {
    number: RequestNumber,
    argument: PhantomData<fn(&mut T)>,
}

#[cfg(not(target_os = "illumos"))]
const PARAMETER_MASK: u32 = 0x1fff;
#[cfg(target_os = "illumos")]
const PARAMETER_MASK: u32 = 0xff;
#[cfg(any(
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "illumos"
))]
const IOC_OUT: u32 = 0x4000_0000;
const IOC_IN: u32 = 0x8000_0000;

const fn ioc(direction: u32, group: u8, number: u8, size: usize) -> RequestNumber {
    (direction | ((size as u32 & PARAMETER_MASK) << 16) | ((group as u32) << 8) | number as u32)
        as RequestNumber
}

const unsafe fn iow<T>(group: u8, number: u8) -> Request<T> {
    Request { number: ioc(IOC_IN, group, number, size_of::<T>()), argument: PhantomData }
}

#[cfg(any(
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "illumos"
))]
const unsafe fn iowr<T>(group: u8, number: u8) -> Request<T> {
    Request { number: ioc(IOC_IN | IOC_OUT, group, number, size_of::<T>()), argument: PhantomData }
}

pub(crate) struct RouteSocket {
    query: AsyncFd<OwnedFd>,
    index: u32,
    name: String,
    pid: i32,
    sequence: AtomicI32,
}

pub(crate) struct Changes {
    socket: AsyncFd<OwnedFd>,
    lost: Option<Change>,
}

#[derive(Debug, Clone, Copy)]
struct Asked {
    pid: i32,
    seq: i32,
}

impl RouteSocket {
    pub(crate) fn open(name: &Name) -> io::Result<(Self, Changes)> {
        let index = index_of(name.as_str())?;
        let query = route_socket()?;
        let changes = Changes { socket: route_socket()?, lost: None };
        let pid = i32::try_from(std::process::id()).map_err(io::Error::other)?;
        let name = name.as_str().to_owned();
        Ok((Self { query, index, name, pid, sequence: AtomicI32::new(0) }, changes))
    }

    fn asked(&self) -> Asked {
        Asked { pid: self.pid, seq: self.sequence.fetch_add(1, Ordering::Relaxed) }
    }

    fn remove_all_but(&self, control: &OwnedFd, address: Ipv6Addr) -> io::Result<()> {
        for stray in link_locals(&self.name)?.into_iter().filter(|held| *held != address) {
            link_local::remove(control, &self.name, stray)?;
        }
        Ok(())
    }

    #[cfg(target_os = "illumos")]
    async fn put_on_link(&self, ours: Ipv6Addr) -> io::Result<()> {
        let prefix = Ipv6Addr::from_bits(ours.to_bits() & LINK_LOCAL_MASK.to_bits());
        let sockaddrs = [prefix, ours, LINK_LOCAL_MASK].map(sockaddr_of_ipv6);
        let addrs = RTA_DST | RTA_GATEWAY | RTA_NETMASK;
        let route = message(RTM_ADD, RTF_UP | RTF_STATIC, addrs, &sockaddrs.concat(), self.asked());
        match send(&self.query, &route).await {
            Err(why) if why.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            sent => sent,
        }
    }

    #[cfg(target_os = "dragonfly")]
    async fn off_link(&self, address: Ipv6Addr) {
        while self.next_hop(address.into()).await.is_ok_and(|hop| hop == address) {
            tokio::time::sleep(BETWEEN_LOOKUPS).await;
        }
    }
}

fn index_of(name: &str) -> io::Result<u32> {
    let name = CString::new(name).map_err(io::Error::other)?;
    // SAFETY: `name` is a `CString`, so it is null-terminated, and
    // `if_nametoindex` only reads it.
    match unsafe { libc::if_nametoindex(name.as_ptr()) } {
        0 => Err(io::Error::last_os_error()),
        index => Ok(index),
    }
}

fn route_socket() -> io::Result<AsyncFd<OwnedFd>> {
    let socket = rustix::net::socket(AddressFamily::ROUTE, SocketType::RAW, None)?;
    rustix::io::ioctl_fionbio(&socket, true)?;
    // SAFETY: `socket` is an open `OwnedFd` that we give to the `AsyncFd`, so
    // it stays open as long as the `AsyncFd` does and always names the same
    // socket.
    unsafe { AsyncFd::register(socket) }.map_err(io::Error::from)
}

fn control() -> io::Result<OwnedFd> {
    Ok(rustix::net::socket(AddressFamily::INET6, SocketType::DGRAM, None)?)
}

async fn send(socket: &AsyncFd<OwnedFd>, message: &[u8]) -> io::Result<()> {
    let written = socket.async_io(Interest::WRITABLE, |fd| Ok(rustix::io::write(fd, message)?));
    written.await.map(drop)
}

async fn receive(socket: &AsyncFd<OwnedFd>) -> io::Result<Vec<u8>> {
    let mut buffer = vec![0; MESSAGE];
    let read = socket.async_io(Interest::READABLE, |fd| Ok(rustix::io::read(fd, &mut buffer[..])?));
    let length = read.await?;
    buffer.truncate(length);
    Ok(buffer)
}

impl fib::Changes for Changes {
    async fn next(&mut self) -> Option<Change> {
        if let Some(change) = self.lost.take() {
            return Some(change);
        }
        loop {
            let received = receive(&self.socket).await;
            if let ControlFlow::Break(change) = self.heard(received) {
                return change;
            }
        }
    }
}

impl Changes {
    fn heard(&mut self, received: io::Result<Vec<u8>>) -> ControlFlow<Option<Change>> {
        match received {
            Ok(message) if message.is_empty() => ControlFlow::Break(None),
            Ok(message) => change(&message)
                .map_or(ControlFlow::Continue(()), |change| ControlFlow::Break(Some(change))),
            Err(why) if why.raw_os_error() == Some(libc::ENOBUFS) => {
                self.lost = Some(Change::Addresses);
                ControlFlow::Break(Some(Change::Routes))
            }
            Err(_) => ControlFlow::Break(None),
        }
    }
}

fn change(message: &[u8]) -> Option<Change> {
    match *message.get(TYPE)? {
        RTM_ADD | RTM_DELETE | RTM_CHANGE => Some(Change::Routes),
        RTM_NEWADDR | RTM_DELADDR => Some(Change::Addresses),
        _ => None,
    }
}

impl Kernel for RouteSocket {
    async fn next_hop(&self, destination: IpAddr) -> io::Result<IpAddr> {
        let asked = self.asked();
        send(&self.query, &request(destination, self.index, asked)).await?;
        loop {
            let message = receive(&self.query).await?;
            if message.is_empty() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if answers(&message, asked) {
                return answer(&message, destination);
            }
        }
    }

    async fn addresses(&self) -> io::Result<Vec<Address>> {
        addresses_of(&self.name)
    }

    async fn own_link_local(&self, address: Ipv6Addr) -> io::Result<()> {
        generation::finish(&self.name).await?;
        let control = control()?;
        if !link_locals(&self.name)?.contains(&address) {
            #[cfg(target_os = "dragonfly")]
            {
                self.remove_all_but(&control, address)?;
                tokio::time::timeout(ROUTE_GOES_WITHIN, self.off_link(address)).await.ok();
            }
            link_local::add(&control, &self.name, address)?;
            #[cfg(target_os = "illumos")]
            self.put_on_link(address).await?;
        }
        self.remove_all_but(&control, address)
    }

    async fn pace_neighbors(&self, family: Family) -> io::Result<()> {
        match family {
            Family::Ipv4 => Ok(()),
            Family::Ipv6 => neighbors::pace(&self.name).await,
        }
    }
}

fn request(destination: IpAddr, index: u32, asked: Asked) -> Vec<u8> {
    message(RTM_GET, RTF_UP, RTA_DST, &destination_sockaddr(destination, index), asked)
}

fn message(kind: u8, flags: i32, addrs: i32, sockaddrs: &[u8], asked: Asked) -> Vec<u8> {
    let mut message = vec![0; rtm::HEADER];
    message.extend_from_slice(sockaddrs);
    let length = u16::try_from(message.len()).unwrap_or(u16::MAX);
    put(&mut message, LENGTH, &length.to_ne_bytes());
    message[VERSION] = rtm::VERSION;
    message[TYPE] = kind;
    if let Some(at) = rtm::HDRLEN {
        let header = u16::try_from(rtm::HEADER).unwrap_or(u16::MAX);
        put(&mut message, at, &header.to_ne_bytes());
    }
    #[cfg(target_os = "openbsd")]
    put(&mut message, rtm::TABLE, &routing_table().to_ne_bytes());
    put(&mut message, rtm::FLAGS, &flags.to_ne_bytes());
    put(&mut message, ADDRS, &addrs.to_ne_bytes());
    put(&mut message, rtm::PID, &asked.pid.to_ne_bytes());
    put(&mut message, rtm::SEQ, &asked.seq.to_ne_bytes());
    message
}

#[cfg(target_os = "openbsd")]
fn routing_table() -> u16 {
    // SAFETY: This is the declaration in the system's `<sys/socket.h>`. The
    // function takes nothing and only returns the process's routing table.
    unsafe extern "C" {
        safe fn getrtable() -> libc::c_int;
    }
    u16::try_from(getrtable()).unwrap_or_default()
}

fn destination_sockaddr(destination: IpAddr, index: u32) -> Vec<u8> {
    match destination {
        IpAddr::V4(at) => sockaddr(libc::AF_INET, SOCKADDR_IN, IN_ADDRESS, &at.octets()),
        IpAddr::V6(at) => {
            let mut bytes = sockaddr_of_ipv6(at);
            if at.is_unicast_link_local() {
                sa::scope(&mut bytes, index);
            }
            bytes
        }
    }
}

fn sockaddr_of_ipv6(address: Ipv6Addr) -> Vec<u8> {
    sockaddr(libc::AF_INET6, sa::IN6, IN6_ADDRESS, &address.octets())
}

fn sockaddr(family: i32, length: usize, address: Range<usize>, octets: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0; sa::padded(length)];
    bytes[..2].copy_from_slice(&sa::head(family, length));
    bytes[address].copy_from_slice(octets);
    bytes
}

fn put(message: &mut [u8], at: usize, bytes: &[u8]) {
    message[at..at + bytes.len()].copy_from_slice(bytes);
}

fn field<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at.checked_add(N)?)?.try_into().ok()
}

fn int(message: &[u8], at: usize) -> Option<i32> {
    field::<4>(message, at).map(i32::from_ne_bytes)
}

fn answers(message: &[u8], asked: Asked) -> bool {
    message.get(TYPE) == Some(&RTM_GET)
        && int(message, rtm::PID) == Some(asked.pid)
        && int(message, rtm::SEQ) == Some(asked.seq)
}

fn answer(message: &[u8], destination: IpAddr) -> io::Result<IpAddr> {
    match int(message, rtm::ERRNO) {
        None | Some(0) => Ok(gateway(message).unwrap_or(destination)),
        Some(errno) => Err(io::Error::from_raw_os_error(errno)),
    }
}

fn gateway(message: &[u8]) -> Option<IpAddr> {
    let flags = int(message, rtm::FLAGS)?;
    if flags & RTF_GATEWAY == 0 {
        return None;
    }
    ip(sockaddr_of(message, RTA_GATEWAY)?)
}

fn sockaddrs_at(message: &[u8]) -> usize {
    let length = rtm::HDRLEN.and_then(|at| field::<2>(message, at));
    length.map_or(rtm::HEADER, |length| usize::from(u16::from_ne_bytes(length)))
}

fn sockaddr_of(message: &[u8], wanted: i32) -> Option<&[u8]> {
    let addrs = int(message, ADDRS)?;
    if addrs & wanted == 0 {
        return None;
    }
    let mut before =
        (0..wanted.trailing_zeros()).map(|bit| 1 << bit).filter(|bit| addrs & bit != 0);
    let at = before
        .try_fold(sockaddrs_at(message), |at, _| at.checked_add(sa::span(message.get(at..)?)?))?;
    message.get(at..)
}

fn ip(sockaddr: &[u8]) -> Option<IpAddr> {
    match sa::family(sockaddr)? {
        libc::AF_INET => {
            let octets: [u8; 4] = sockaddr.get(IN_ADDRESS)?.try_into().ok()?;
            Some(IpAddr::V4(Ipv4Addr::from(octets)))
        }
        libc::AF_INET6 => {
            let octets: [u8; 16] = sockaddr.get(IN6_ADDRESS)?.try_into().ok()?;
            Some(IpAddr::V6(unscoped(Ipv6Addr::from(octets))))
        }
        _ => None,
    }
}

fn unscoped(address: Ipv6Addr) -> Ipv6Addr {
    if !sa::SCOPE_EMBEDDED || !address.is_unicast_link_local() {
        return address;
    }
    let mut octets = address.octets();
    octets[2..4].fill(0);
    Ipv6Addr::from(octets)
}

fn prefix(netmask: &[u8], address: IpAddr) -> u8 {
    let span = match address {
        IpAddr::V4(_) => IN_ADDRESS,
        IpAddr::V6(_) => IN6_ADDRESS,
    };
    let octets = netmask.get(span.start..).unwrap_or_default().iter().take(span.len());
    let ones: u32 = octets.map(|octet| octet.count_ones()).sum();
    u8::try_from(ones).unwrap_or(u8::MAX)
}

struct Interfaces(*mut libc::ifaddrs);

impl Interfaces {
    fn list() -> io::Result<Self> {
        let mut first = std::ptr::null_mut();
        // SAFETY: `first` is a local pointer that `getifaddrs` may write the
        // head of its list to.
        match unsafe { libc::getifaddrs(&mut first) } {
            0 => Ok(Self(first)),
            _ => Err(io::Error::last_os_error()),
        }
    }

    fn entries(&self) -> impl Iterator<Item = &libc::ifaddrs> {
        // SAFETY: `self.0` is the head of the list that `getifaddrs` made, or
        // null, which `as_ref` checks for. The list is freed only when `self`
        // is dropped, and the reference borrows `self`.
        let first = unsafe { self.0.as_ref() };
        // SAFETY: `ifa_next` is the next entry of the list that `getifaddrs`
        // made, or null at its end, which `as_ref` checks for. The list lives
        // as long as `self`, which the references borrow.
        std::iter::successors(first, |entry| unsafe { entry.ifa_next.as_ref() })
    }
}

impl Drop for Interfaces {
    fn drop(&mut self) {
        // SAFETY: `self.0` came from `getifaddrs`, and this is the only place
        // that frees it. Every reference into the list borrows `self`, so none
        // is left.
        unsafe { libc::freeifaddrs(self.0) }
    }
}

fn addresses_of(name: &str) -> io::Result<Vec<Address>> {
    let interfaces = Interfaces::list()?;
    Ok(interfaces.entries().filter(|entry| named(entry, name)).filter_map(address).collect())
}

fn link_locals(name: &str) -> io::Result<Vec<Ipv6Addr>> {
    let held = addresses_of(name)?.into_iter().filter_map(|held| match held.address {
        IpAddr::V6(at) if at.is_unicast_link_local() => Some(at),
        _ => None,
    });
    Ok(held.collect())
}

fn named(entry: &libc::ifaddrs, name: &str) -> bool {
    // SAFETY: `entry` is part of a list that `getifaddrs` made, in which every
    // `ifa_name` is a null-terminated string that lives as long as the list.
    let entry = unsafe { CStr::from_ptr(entry.ifa_name) }.to_bytes();
    let name = name.as_bytes();
    entry == name
        || LOGICAL && entry.strip_prefix(name).is_some_and(|logical| logical.starts_with(b":"))
}

fn address(entry: &libc::ifaddrs) -> Option<Address> {
    // SAFETY: `entry` is part of a list that `getifaddrs` made, in which
    // `ifa_addr` is null or points to a socket address that lives as long as
    // the list. `as_ref` checks for null.
    let family = i32::from(unsafe { entry.ifa_addr.as_ref() }?.sa_family);
    // SAFETY: `ifa_addr` points to a socket address, as above, and `family` is
    // the family it gives. We are done with the slice before we return.
    let address = ip(unsafe { borrowed(entry.ifa_addr, family) })?;
    if address.is_unspecified() {
        return None;
    }
    // SAFETY: `ifa_netmask` is null or points to a socket address in the same
    // list, and we are done with the slice before we return. We rely on
    // `getifaddrs` having allocated as much for the netmask as an address of
    // `family` takes, or as the netmask's own length octet says.
    let prefix = prefix(unsafe { borrowed(entry.ifa_netmask, family) }, address);
    Some(Address { address, prefix })
}

unsafe fn borrowed<'a>(sockaddr: *const libc::sockaddr, family: i32) -> &'a [u8] {
    if sockaddr.is_null() {
        return &[];
    }
    // SAFETY: `sockaddr` is not null, as we checked above, and the caller of
    // `borrowed` promises that it points to a socket address of `family` that
    // outlives the slice. `sa::length` gives the length of such an address.
    unsafe {
        let length = sa::length(sockaddr, family);
        std::slice::from_raw_parts(sockaddr.cast::<u8>(), length)
    }
}

fn interface_name<const N: usize>(name: &str) -> io::Result<[libc::c_char; N]> {
    if name.len() >= N {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the device's name is too long"));
    }
    let mut named = [0; N];
    for (to, &byte) in named.iter_mut().zip(name.as_bytes()) {
        *to = libc::c_char::from_ne_bytes([byte]);
    }
    Ok(named)
}

fn sockaddr_in6(address: Ipv6Addr) -> libc::sockaddr_in6 {
    // SAFETY: `sockaddr_in6` holds only integers, and all of them may be zero.
    let mut sockaddr: libc::sockaddr_in6 = unsafe { std::mem::zeroed() };
    #[cfg(not(target_os = "illumos"))]
    {
        sockaddr.sin6_len = size_of::<libc::sockaddr_in6>() as u8;
    }
    sockaddr.sin6_family = libc::AF_INET6 as libc::sa_family_t;
    sockaddr.sin6_addr.s6_addr = address.octets();
    sockaddr
}

fn ioctl<T>(control: &OwnedFd, request: &Request<T>, argument: &mut T) -> io::Result<()> {
    let argument = std::ptr::from_mut(argument);
    // SAFETY: `argument` was borrowed mutably, so it is valid for reads and
    // writes of a `T`, and whoever made the `Request<T>` promised that the
    // request takes a pointer to one.
    match unsafe { libc::ioctl(control.as_raw_fd(), request.number, argument) } {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(not(target_os = "illumos"))]
mod link_local {
    use std::io;
    use std::net::Ipv6Addr;
    use std::os::fd::OwnedFd;

    use super::{LINK_LOCAL_MASK, Request, interface_name, ioctl, iow, sockaddr_in6};

    const INFINITE: u32 = u32::MAX;

    #[cfg(any(
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd"
    ))]
    const IFREQ_UNION: usize = 272;
    #[cfg(target_os = "macos")]
    const IFREQ_UNION: usize = size_of::<libc::in6_ifreq>() - libc::IFNAMSIZ;

    #[repr(C)]
    struct Lifetime {
        expire: libc::time_t,
        preferred: libc::time_t,
        valid_for: u32,
        preferred_for: u32,
    }

    #[repr(C)]
    struct Aliasreq {
        name: [libc::c_char; libc::IFNAMSIZ],
        address: libc::sockaddr_in6,
        destination: libc::sockaddr_in6,
        prefixmask: libc::sockaddr_in6,
        flags: libc::c_int,
        lifetime: Lifetime,
        #[cfg(target_os = "freebsd")]
        vhid: libc::c_int,
    }

    #[repr(C)]
    struct Ifreq {
        name: [libc::c_char; libc::IFNAMSIZ],
        address: libc::sockaddr_in6,
        rest: [u8; IFREQ_UNION - size_of::<libc::sockaddr_in6>()],
    }

    #[cfg(target_os = "freebsd")]
    // SAFETY: The request takes a pointer to the system's structure that
    // `Aliasreq` is laid out as.
    const SIOCAIFADDR_IN6: Request<Aliasreq> = unsafe { iow::<Aliasreq>(b'i', 27) };
    #[cfg(target_os = "netbsd")]
    // SAFETY: The request takes a pointer to the system's structure that
    // `Aliasreq` is laid out as.
    const SIOCAIFADDR_IN6: Request<Aliasreq> = unsafe { iow::<Aliasreq>(b'i', 107) };
    #[cfg(any(target_os = "dragonfly", target_os = "openbsd", target_os = "macos"))]
    // SAFETY: The request takes a pointer to the system's structure that
    // `Aliasreq` is laid out as.
    const SIOCAIFADDR_IN6: Request<Aliasreq> = unsafe { iow::<Aliasreq>(b'i', 26) };
    // SAFETY: The request takes a pointer to the system's structure that
    // `Ifreq` is laid out as.
    const SIOCDIFADDR_IN6: Request<Ifreq> = unsafe { iow::<Ifreq>(b'i', 25) };

    pub(super) fn add(control: &OwnedFd, name: &str, address: Ipv6Addr) -> io::Result<()> {
        // SAFETY: `Aliasreq` holds only integers and structures of integers,
        // and all of them may be zero.
        let mut request: Aliasreq = unsafe { std::mem::zeroed() };
        request.name = interface_name(name)?;
        request.address = sockaddr_in6(address);
        request.prefixmask = sockaddr_in6(LINK_LOCAL_MASK);
        request.lifetime.valid_for = INFINITE;
        request.lifetime.preferred_for = INFINITE;
        ioctl(control, &SIOCAIFADDR_IN6, &mut request)
    }

    pub(super) fn remove(control: &OwnedFd, name: &str, address: Ipv6Addr) -> io::Result<()> {
        // SAFETY: `Ifreq` holds only integers and structures of integers, and
        // all of them may be zero.
        let mut request: Ifreq = unsafe { std::mem::zeroed() };
        request.name = interface_name(name)?;
        request.address = sockaddr_in6(address);
        ioctl(control, &SIOCDIFADDR_IN6, &mut request)
    }
}

#[cfg(any(target_os = "dragonfly", target_os = "freebsd", target_os = "netbsd"))]
mod nd6 {
    use std::io;
    use std::os::fd::OwnedFd;

    use super::{Request, interface_name, ioctl, iowr};

    #[cfg(not(target_os = "dragonfly"))]
    pub(super) const AUTO_LINKLOCAL: u32 = 0x20;

    #[cfg(any(target_os = "dragonfly", target_os = "freebsd"))]
    #[repr(C)]
    struct Info {
        linkmtu: u32,
        maxmtu: u32,
        basereachable: u32,
        reachable: u32,
        retrans: u32,
        flags: u32,
        recalctm: libc::c_int,
        chlim: u8,
        #[cfg(target_os = "dragonfly")]
        reserved: u8,
        initialized: u8,
        randomseed0: [u8; 8],
        randomseed1: [u8; 8],
        randomid: [u8; 8],
    }

    #[cfg(target_os = "netbsd")]
    #[repr(C)]
    struct Info {
        chlim: u8,
        basereachable: u32,
        retrans: u32,
        flags: u32,
    }

    #[repr(C)]
    struct Ndireq {
        name: [libc::c_char; libc::IFNAMSIZ],
        info: Info,
    }

    #[cfg(any(target_os = "dragonfly", target_os = "freebsd"))]
    const GET: u8 = 108;
    #[cfg(any(target_os = "dragonfly", target_os = "freebsd"))]
    const SET: u8 = 109;
    #[cfg(target_os = "netbsd")]
    const GET: u8 = 113;
    #[cfg(target_os = "netbsd")]
    const SET: u8 = 114;

    // SAFETY: The request takes a pointer to the system's structure that
    // `Ndireq` is laid out as.
    const SIOCGIFINFO_IN6: Request<Ndireq> = unsafe { iowr::<Ndireq>(b'i', GET) };
    // SAFETY: The request takes a pointer to the system's structure that
    // `Ndireq` is laid out as.
    const SIOCSIFINFO_IN6: Request<Ndireq> = unsafe { iowr::<Ndireq>(b'i', SET) };

    pub(super) fn flags(control: &OwnedFd, name: &str) -> io::Result<u32> {
        // SAFETY: `Ndireq` holds only integers and arrays of integers, and all
        // of them may be zero.
        let mut request: Ndireq = unsafe { std::mem::zeroed() };
        request.name = interface_name(name)?;
        ioctl(control, &SIOCGIFINFO_IN6, &mut request)?;
        Ok(request.info.flags)
    }

    pub(super) fn set(control: &OwnedFd, name: &str, flags: u32, retrans: u32) -> io::Result<()> {
        // SAFETY: `Ndireq` holds only integers and arrays of integers, and all
        // of them may be zero.
        let mut request: Ndireq = unsafe { std::mem::zeroed() };
        request.name = interface_name(name)?;
        request.info.flags = flags;
        request.info.retrans = retrans;
        ioctl(control, &SIOCSIFINFO_IN6, &mut request)
    }
}

#[cfg(any(target_os = "freebsd", target_os = "netbsd"))]
mod generation {
    use std::io;

    use super::{control, nd6};

    pub(super) async fn finish(name: &str) -> io::Result<()> {
        let control = control()?;
        let flags = nd6::flags(&control, name)?;
        nd6::set(&control, name, flags & !nd6::AUTO_LINKLOCAL, 0)
    }
}

#[cfg(any(target_os = "dragonfly", target_os = "freebsd", target_os = "netbsd"))]
mod neighbors {
    use std::io;

    use super::{RETRANS_MS, control, nd6};

    pub(super) async fn pace(name: &str) -> io::Result<()> {
        let control = control()?;
        let flags = nd6::flags(&control, name)?;
        nd6::set(&control, name, flags, RETRANS_MS)
    }
}

#[cfg(target_os = "openbsd")]
mod generation {
    use std::io;

    use super::{Request, control, interface_name, ioctl, iow};

    #[repr(C)]
    struct Afreq {
        name: [libc::c_char; libc::IFNAMSIZ],
        family: libc::sa_family_t,
    }

    // SAFETY: The request takes a pointer to the system's structure that
    // `Afreq` is laid out as.
    const SIOCIFAFATTACH: Request<Afreq> = unsafe { iow::<Afreq>(b'i', 171) };

    pub(super) async fn finish(name: &str) -> io::Result<()> {
        let mut request =
            Afreq { name: interface_name(name)?, family: libc::AF_INET6 as libc::sa_family_t };
        ioctl(&control()?, &SIOCIFAFATTACH, &mut request)
    }
}

#[cfg(any(target_os = "dragonfly", target_os = "macos"))]
mod generation {
    use std::io;

    pub(super) async fn finish(_name: &str) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(any(target_os = "openbsd", target_os = "macos"))]
mod neighbors {
    use std::io;

    pub(super) async fn pace(_name: &str) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(target_os = "illumos")]
mod lif {
    use std::io;
    use std::net::Ipv6Addr;
    use std::os::fd::OwnedFd;

    use super::{Request, interface_name, ioctl, iow, iowr, sockaddr_in6};

    const NAME: usize = 32;
    const SIZE: usize = 376;
    const UNION: usize = 42;

    pub(super) const IFF_UP: u64 = 0x1;
    pub(super) const IFF_POINTOPOINT: u64 = 0x10;
    pub(super) const IFF_NOLINKLOCAL: u64 = 0x0200_0000_0000;

    #[repr(C)]
    pub(super) struct Lifreq {
        name: [libc::c_char; NAME],
        addrlen: libc::c_int,
        kind: libc::c_uint,
        pub(super) union: Union,
    }

    #[repr(C)]
    pub(super) union Union {
        address: libc::sockaddr_in6,
        flags: u64,
        mtu: libc::c_uint,
        pub(super) info: Info,
        padding: [u64; UNION],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct Info {
        pub(super) maxhops: u8,
        pub(super) reachtime: u32,
        pub(super) reachretrans: u32,
        pub(super) maxmtu: u32,
    }

    const _: () = assert!(size_of::<Lifreq>() == SIZE);

    // SAFETY: The request takes a pointer to the system's structure that
    // `Lifreq` is laid out as.
    pub(super) const SIOCLIFREMOVEIF: Request<Lifreq> = unsafe { iow::<Lifreq>(b'i', 110) };
    // SAFETY: The request takes a pointer to the system's structure that
    // `Lifreq` is laid out as.
    pub(super) const SIOCSLIFADDR: Request<Lifreq> = unsafe { iow::<Lifreq>(b'i', 112) };
    // SAFETY: The request takes a pointer to the system's structure that
    // `Lifreq` is laid out as.
    pub(super) const SIOCSLIFDSTADDR: Request<Lifreq> = unsafe { iow::<Lifreq>(b'i', 114) };
    // SAFETY: The request takes a pointer to the system's structure that
    // `Lifreq` is laid out as.
    const SIOCSLIFFLAGS: Request<Lifreq> = unsafe { iow::<Lifreq>(b'i', 116) };
    // SAFETY: The request takes a pointer to the system's structure that
    // `Lifreq` is laid out as.
    const SIOCGLIFFLAGS: Request<Lifreq> = unsafe { iowr::<Lifreq>(b'i', 117) };
    // SAFETY: The request takes a pointer to the system's structure that
    // `Lifreq` is laid out as.
    const SIOCGLIFMTU: Request<Lifreq> = unsafe { iowr::<Lifreq>(b'i', 122) };
    // SAFETY: The request takes a pointer to the system's structure that
    // `Lifreq` is laid out as.
    pub(super) const SIOCSLIFNETMASK: Request<Lifreq> = unsafe { iow::<Lifreq>(b'i', 126) };
    // SAFETY: The request takes a pointer to the system's structure that
    // `Lifreq` is laid out as.
    pub(super) const SIOCSLIFLNKINFO: Request<Lifreq> = unsafe { iow::<Lifreq>(b'i', 139) };

    pub(super) fn request(name: &str) -> io::Result<Lifreq> {
        // SAFETY: `Lifreq` holds integers and a union of integers and
        // structures of integers, and all of them may be zero.
        let mut request: Lifreq = unsafe { std::mem::zeroed() };
        request.name = interface_name(name)?;
        Ok(request)
    }

    pub(super) fn set_address(
        control: &OwnedFd,
        name: &str,
        command: &Request<Lifreq>,
        address: Ipv6Addr,
    ) -> io::Result<()> {
        let mut request = request(name)?;
        request.union.address = sockaddr_in6(address);
        ioctl(control, command, &mut request)
    }

    pub(super) fn flags(control: &OwnedFd, name: &str) -> io::Result<u64> {
        let mut request = request(name)?;
        ioctl(control, &SIOCGLIFFLAGS, &mut request)?;
        // SAFETY: `request` started as zeros, so every octet of the union is
        // initialized, and a `u64` may have any bit pattern.
        Ok(unsafe { request.union.flags })
    }

    pub(super) fn mtu(control: &OwnedFd, name: &str) -> io::Result<u32> {
        let mut request = request(name)?;
        ioctl(control, &SIOCGLIFMTU, &mut request)?;
        // SAFETY: `request` started as zeros, so every octet of the union is
        // initialized, and a `c_uint` may have any bit pattern.
        Ok(unsafe { request.union.mtu })
    }

    pub(super) fn set_flags(control: &OwnedFd, name: &str, flags: u64) -> io::Result<()> {
        let mut request = request(name)?;
        request.union.flags = flags;
        ioctl(control, &SIOCSLIFFLAGS, &mut request)
    }

    pub(super) fn raise(control: &OwnedFd, name: &str, flag: u64) -> io::Result<()> {
        let flags = flags(control, name)?;
        match flags & flag {
            0 => set_flags(control, name, flags | flag),
            _ => Ok(()),
        }
    }
}

#[cfg(target_os = "illumos")]
mod link_local {
    use std::io;
    use std::net::Ipv6Addr;
    use std::os::fd::OwnedFd;

    use super::{LINK_LOCAL_MASK, lif};

    pub(super) fn add(control: &OwnedFd, name: &str, address: Ipv6Addr) -> io::Result<()> {
        lif::set_address(control, name, &lif::SIOCSLIFADDR, address)?;
        lif::set_address(control, name, &lif::SIOCSLIFNETMASK, LINK_LOCAL_MASK)?;
        if lif::flags(control, name)? & lif::IFF_POINTOPOINT != 0 {
            lif::set_address(control, name, &lif::SIOCSLIFDSTADDR, address)?;
        }
        lif::raise(control, name, lif::IFF_UP)
    }

    pub(super) fn remove(control: &OwnedFd, name: &str, address: Ipv6Addr) -> io::Result<()> {
        lif::set_address(control, name, &lif::SIOCLIFREMOVEIF, address)
    }
}

#[cfg(target_os = "illumos")]
mod generation {
    use std::io;

    use rustix::net::{AddressFamily, SocketType};

    use super::{control, lif};

    const IFCONFIG: &str = "/sbin/ifconfig";

    pub(super) async fn finish(name: &str) -> io::Result<()> {
        let control = control()?;
        if lif::flags(&control, name).is_err() {
            plumb(name).await?;
        }
        lif::raise(&control, name, lif::IFF_NOLINKLOCAL)
    }

    async fn plumb(name: &str) -> io::Result<()> {
        let ipv4 = rustix::net::socket(AddressFamily::INET, SocketType::DGRAM, None)?;
        let mtu = lif::mtu(&ipv4, name)?.to_string();
        let arguments = [name, "inet6", "plumb", "mtu", &mtu];
        let status = tokio::process::Command::new(IFCONFIG).args(arguments).status().await?;
        match status.success() {
            true => Ok(()),
            false => Err(io::Error::other(format!("{IFCONFIG} {}: {status}", arguments.join(" ")))),
        }
    }
}

#[cfg(target_os = "illumos")]
mod neighbors {
    use std::io;

    use super::{RETRANS_MS, control, ioctl, lif};

    pub(super) async fn pace(name: &str) -> io::Result<()> {
        let control = control()?;
        let mut request = lif::request(name)?;
        let info = lif::Info { maxhops: 0, reachtime: 0, reachretrans: RETRANS_MS, maxmtu: 0 };
        request.union.info = info;
        ioctl(&control, &lif::SIOCSLIFLNKINFO, &mut request)
    }
}
