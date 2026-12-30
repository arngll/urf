// SPDX-License-Identifier: ISC

use std::fmt;
use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::num::NonZeroU32;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::sync::Arc;

use bytes::Bytes;
use rax25_wire::{Family, Kind, LONGEST_MESSAGE, Name};
use rustix::event::{Timespec, epoll};
use rustix::fs::MemfdFlags;
use rustix::io::Errno;
use rustix::ioctl::{Getter, Opcode};
use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags,
    SendAncillaryBuffer, SendAncillaryMessage, SendFlags, Shutdown, SocketAddrAny, SocketAddrUnix,
    SocketFlags, SocketType, sockopt,
};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

const SIOCOUTQ: Opcode = libc::TIOCOUTQ as Opcode;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Cookie(u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Inode(u64);

pub(crate) struct Pair {
    pub(crate) cookie: Cookie,
    pub(crate) inode: Inode,
    pub(crate) ours: End,
    pub(crate) program: OwnedFd,
}

pub(crate) struct End {
    pub(crate) incoming: Incoming,
    pub(crate) outgoing: Outgoing,
    socket_type: SocketType,
}

pub(crate) struct Incoming {
    socket: Arc<AsyncFd<OwnedFd>>,
    socket_type: SocketType,
    buffer: Box<[u8]>,
}

pub(crate) struct Outgoing {
    socket: Arc<AsyncFd<OwnedFd>>,
}

struct Wakes(AsyncFd<OwnedFd>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Charge(NonZeroU32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Offered {
    Taken,
    Full,
}

#[derive(Debug)]
pub(crate) enum Received {
    Message(Message),
    Closed,
}

#[derive(Debug)]
pub(crate) struct Message {
    pub(crate) data: Bytes,
    pub(crate) attached: Vec<OwnedFd>,
}

impl Cookie {
    pub(crate) fn of(socket: impl AsFd) -> Result<Self, Errno> {
        Ok(Self(sockopt::socket_cookie(socket)?))
    }

    #[cfg(test)]
    pub(crate) fn new(number: u64) -> Self {
        Self(number)
    }

    pub(crate) fn number(self) -> u64 {
        self.0
    }
}

impl Inode {
    pub(crate) const NO_FILE: Self = Self(0);

    fn of(file: impl AsFd) -> Result<Self, Errno> {
        Ok(Self(rustix::fs::fstat(file)?.st_ino))
    }

    #[cfg(test)]
    pub(crate) fn new(number: u64) -> Self {
        Self(number)
    }

    pub(crate) fn number(self) -> u64 {
        self.0
    }
}

impl fmt::Display for Cookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:x}", self.0)
    }
}

impl Pair {
    pub(crate) fn new(family: Family, kind: Kind) -> io::Result<Self> {
        let socket_type = match kind {
            Kind::Stream => SocketType::STREAM,
            Kind::Seqpacket | Kind::Dgram | Kind::Raw | Kind::Packet => SocketType::SEQPACKET,
        };
        let (ours, program) = socketpair(socket_type)?;
        let cookie = Cookie::of(&program)?;
        let inode = Inode::of(&program)?;
        let name = Name { family, kind, cookie: cookie.0 };
        let address = SocketAddrUnix::new_abstract_name(name.to_string().as_bytes())?;
        rustix::net::bind(&program, &address)?;
        Ok(Self { cookie, inode, ours: End::new(ours)?, program })
    }
}

impl Charge {
    pub(crate) fn measure(length: usize) -> io::Result<Self> {
        let (ours, _program) = socketpair(SocketType::SEQPACKET)?;
        send(ours.as_fd(), &vec![0; length], Some(ours.as_fd()))?;
        let charged = unreceived(ours.as_fd())?;
        let nothing = || io::Error::other("a message on a socket pair was charged nothing");
        NonZeroU32::new(charged).map(Self).ok_or_else(nothing)
    }
}

impl End {
    pub(crate) fn new(fd: OwnedFd) -> io::Result<Self> {
        rustix::io::ioctl_fionbio(&fd, true)?;
        sockopt::set_socket_passcred(&fd, true)?;
        let socket_type = sockopt::socket_type(&fd)?;
        let socket = Arc::new(register(fd)?);
        let buffer = vec![0; LONGEST_MESSAGE].into();
        let incoming = Incoming { socket: socket.clone(), socket_type, buffer };
        Ok(Self { incoming, outgoing: Outgoing { socket }, socket_type })
    }

    pub(crate) fn finish(&self) -> io::Result<()> {
        let how = if self.is_stream() { Shutdown::Both } else { Shutdown::Read };
        Ok(rustix::net::shutdown(self.outgoing.socket.get_ref(), how)?)
    }

    pub(crate) async fn send_end_of_file(&self) -> io::Result<()> {
        if !self.is_stream() {
            self.outgoing.send(&[], None).await?;
        }
        Ok(())
    }

    pub(crate) fn send_end_of_file_again(&self) -> io::Result<()> {
        if !self.is_stream() {
            self.outgoing.try_send(&[], None)?;
        }
        Ok(())
    }

    pub(crate) async fn hung_up(&self) -> io::Result<()> {
        if !self.is_stream() {
            return self.outgoing.hung_up().await;
        }
        let ours = self.outgoing.socket.get_ref();
        let unnamed = || io::Error::other("the program's end has no name");
        let name = rustix::net::getpeername(ours)?.ok_or_else(unnamed)?;
        let wakes = Wakes::of(ours.as_fd())?;
        loop {
            wakes.forget()?;
            if is_free(&name, self.socket_type)? {
                return Ok(());
            }
            wakes.next().await?;
        }
    }

    fn is_stream(&self) -> bool {
        self.socket_type == SocketType::STREAM
    }
}

impl Wakes {
    fn of(socket: BorrowedFd<'_>) -> io::Result<Self> {
        let epoll = epoll::create(epoll::CreateFlags::CLOEXEC)?;
        epoll::add(&epoll, socket, epoll::EventData::new_u64(0), epoll::EventFlags::ET)?;
        Ok(Self(register(epoll)?))
    }

    fn forget(&self) -> io::Result<()> {
        let mut events = [MaybeUninit::uninit()];
        let now = Timespec { tv_sec: 0, tv_nsec: 0 };
        epoll::wait(self.0.get_ref(), &mut events, Some(&now))?;
        Ok(())
    }

    async fn next(&self) -> io::Result<()> {
        self.0.readable().await?.clear_ready();
        Ok(())
    }
}

impl Incoming {
    pub(crate) async fn receive(&mut self) -> io::Result<Received> {
        self.receive_up_to(LONGEST_MESSAGE).await
    }

    pub(crate) async fn receive_up_to(&mut self, longest: usize) -> io::Result<Received> {
        let socket_type = self.socket_type;
        let longest = longest.min(self.buffer.len());
        let buffer = &mut self.buffer[..longest];
        match receive(self.socket.get_ref().as_fd(), socket_type, buffer) {
            Err(why) if why.kind() == io::ErrorKind::WouldBlock => {}
            received => return received,
        }
        self.socket
            .async_io(Interest::READABLE, |fd| receive(fd.as_fd(), socket_type, buffer))
            .await
    }

    pub(crate) fn discard_waiting(&mut self) -> io::Result<()> {
        loop {
            match receive(self.socket.get_ref().as_fd(), self.socket_type, &mut self.buffer) {
                Ok(Received::Message(_)) => {}
                Ok(Received::Closed) => return Ok(()),
                Err(why) if why.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(why) => return Err(why),
            }
        }
    }

    pub(crate) async fn closed(&self) -> io::Result<()> {
        loop {
            let mut ready = self.socket.readable().await?;
            if ready.ready().is_read_closed() {
                return Ok(());
            }
            ready.clear_ready();
        }
    }
}

impl Outgoing {
    pub(crate) async fn send(
        &self,
        data: &[u8],
        attached: Option<BorrowedFd<'_>>,
    ) -> io::Result<usize> {
        self.socket.async_io(Interest::WRITABLE, |fd| send(fd.as_fd(), data, attached)).await
    }

    pub(crate) fn try_send(
        &self,
        data: &[u8],
        attached: Option<BorrowedFd<'_>>,
    ) -> io::Result<usize> {
        send(self.socket.get_ref().as_fd(), data, attached)
    }

    pub(crate) fn offer(&self, data: &[u8], address: &[u8]) -> io::Result<Offered> {
        let attached = attachment(address)?;
        match self.try_send(data, Some(attached.as_fd())) {
            Ok(_) => Ok(Offered::Taken),
            Err(why) if why.kind() == io::ErrorKind::WouldBlock => Ok(Offered::Full),
            Err(why) => Err(why),
        }
    }

    async fn hung_up(&self) -> io::Result<()> {
        loop {
            let mut ready = self.socket.writable().await?;
            if ready.ready().is_write_closed() {
                return Ok(());
            }
            ready.clear_ready();
        }
    }

    pub(crate) fn waiting(&self, charge: Charge) -> io::Result<u32> {
        Ok(unreceived(self.socket.get_ref().as_fd())? / charge.0)
    }
}

fn attachment(address: &[u8]) -> io::Result<OwnedFd> {
    let file = std::fs::File::from(rustix::fs::memfd_create("address", MemfdFlags::CLOEXEC)?);
    file.write_all_at(address, 0)?;
    Ok(file.into())
}

fn socketpair(socket_type: SocketType) -> io::Result<(OwnedFd, OwnedFd)> {
    let flags = SocketFlags::CLOEXEC;
    Ok(rustix::net::socketpair(AddressFamily::UNIX, socket_type, flags, None)?)
}

fn register(fd: OwnedFd) -> io::Result<AsyncFd<OwnedFd>> {
    // SAFETY: `fd` is an open `OwnedFd` that we give to the `AsyncFd`, so it
    // stays open as long as the `AsyncFd` does and always names the same
    // file.
    Ok(unsafe { AsyncFd::register(fd) }?)
}

fn is_free(name: &SocketAddrAny, socket_type: SocketType) -> io::Result<bool> {
    let flags = SocketFlags::CLOEXEC;
    let socket = rustix::net::socket_with(AddressFamily::UNIX, socket_type, flags, None)?;
    match rustix::net::bind(&socket, name) {
        Ok(()) => Ok(true),
        Err(Errno::ADDRINUSE) => Ok(false),
        Err(why) => Err(why.into()),
    }
}

fn unreceived(fd: BorrowedFd<'_>) -> io::Result<u32> {
    // SAFETY: `SIOCOUTQ` on a socket writes one `int`, which is what the
    // `Getter` passes for a `c_int`. `fd` is borrowed, so it is open.
    let charged = unsafe { rustix::ioctl::ioctl(fd, Getter::<SIOCOUTQ, libc::c_int>::new()) }?;
    Ok(charged.cast_unsigned())
}

fn receive(fd: BorrowedFd<'_>, socket_type: SocketType, buffer: &mut [u8]) -> io::Result<Received> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2), ScmCredentials(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let mut buffers = [IoSliceMut::new(buffer)];
    let received = rustix::net::recvmsg(fd, &mut buffers, &mut control, RecvFlags::CMSG_CLOEXEC)?;
    if received.flags.contains(ReturnFlags::TRUNC) {
        let longer = format!("the program sent a message longer than {LONGEST_MESSAGE} octets");
        return Err(io::Error::new(io::ErrorKind::InvalidData, longer));
    }
    let mut credentials = false;
    let mut attached = Vec::new();
    for message in control.drain() {
        match message {
            RecvAncillaryMessage::ScmCredentials(_) => credentials = true,
            RecvAncillaryMessage::ScmRights(descriptors) => attached.extend(descriptors),
            _ => {}
        }
    }
    let closed = match socket_type {
        SocketType::STREAM => received.bytes == 0,
        _ => !credentials,
    };
    if closed {
        return Ok(Received::Closed);
    }
    let data = Bytes::copy_from_slice(&buffer[..received.bytes]);
    Ok(Received::Message(Message { data, attached }))
}

fn send(fd: BorrowedFd<'_>, data: &[u8], attached: Option<BorrowedFd<'_>>) -> io::Result<usize> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    let attached = attached.as_slice();
    if !attached.is_empty() {
        control.push(SendAncillaryMessage::ScmRights(attached));
    }
    Ok(rustix::net::sendmsg(fd, &[IoSlice::new(data)], &mut control, SendFlags::NOSIGNAL)?)
}

#[cfg(test)]
mod tests;
