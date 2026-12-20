// SPDX-License-Identifier: ISC

use std::fmt;
use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::Arc;

use bytes::Bytes;
use rax25_wire::{Family, Kind, Name};
use rustix::io::Errno;
use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags,
    SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketAddrUnix, SocketFlags, SocketType,
    sockopt,
};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

const LONGEST: usize = 65_536;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Cookie(u64);

pub(crate) struct Pair {
    pub(crate) cookie: Cookie,
    pub(crate) ours: End,
    pub(crate) program: OwnedFd,
}

pub(crate) struct End {
    pub(crate) incoming: Incoming,
    pub(crate) outgoing: Outgoing,
}

pub(crate) struct Incoming {
    socket: Arc<AsyncFd<OwnedFd>>,
    buffer: Box<[u8]>,
}

pub(crate) struct Outgoing {
    socket: Arc<AsyncFd<OwnedFd>>,
}

#[derive(Debug)]
pub(crate) enum Received {
    Message(Message),
    Closed,
}

#[derive(Debug)]
pub(crate) struct Message {
    pub(crate) data: Bytes,
    pub(crate) attached: Option<OwnedFd>,
}

impl Cookie {
    pub(crate) fn of(socket: impl AsFd) -> Result<Self, Errno> {
        Ok(Self(sockopt::socket_cookie(socket)?))
    }
}

impl fmt::Display for Cookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:x}", self.0)
    }
}

impl Pair {
    pub(crate) fn new(family: Family, kind: Kind) -> io::Result<Self> {
        let (ours, program) = rustix::net::socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )?;
        let cookie = Cookie::of(&program)?;
        let name = Name { family, kind, cookie: cookie.0 };
        let address = SocketAddrUnix::new_abstract_name(name.to_string().as_bytes())?;
        rustix::net::bind(&program, &address)?;
        Ok(Self { cookie, ours: End::new(ours)?, program })
    }
}

impl End {
    pub(crate) fn new(fd: OwnedFd) -> io::Result<Self> {
        rustix::io::ioctl_fionbio(&fd, true)?;
        sockopt::set_socket_passcred(&fd, true)?;
        let socket = Arc::new(unsafe { AsyncFd::register(fd) }?);
        let incoming = Incoming { socket: socket.clone(), buffer: vec![0; LONGEST].into() };
        Ok(Self { incoming, outgoing: Outgoing { socket } })
    }
}

impl Incoming {
    pub(crate) async fn receive(&mut self) -> io::Result<Received> {
        let buffer = &mut self.buffer;
        match receive(self.socket.get_ref().as_fd(), buffer) {
            Err(why) if why.kind() == io::ErrorKind::WouldBlock => {}
            received => return received,
        }
        self.socket.async_io(Interest::READABLE, |fd| receive(fd.as_fd(), buffer)).await
    }

    pub(crate) fn discard_waiting(&mut self) -> io::Result<()> {
        loop {
            match receive(self.socket.get_ref().as_fd(), &mut self.buffer) {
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
    ) -> io::Result<()> {
        self.socket.async_io(Interest::WRITABLE, |fd| send(fd.as_fd(), data, attached)).await
    }

    pub(crate) fn try_send(&self, data: &[u8], attached: Option<BorrowedFd<'_>>) -> io::Result<()> {
        send(self.socket.get_ref().as_fd(), data, attached)
    }
}

fn receive(fd: BorrowedFd<'_>, buffer: &mut [u8]) -> io::Result<Received> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1), ScmCredentials(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let mut buffers = [IoSliceMut::new(buffer)];
    let received = rustix::net::recvmsg(fd, &mut buffers, &mut control, RecvFlags::CMSG_CLOEXEC)?;
    if received.flags.contains(ReturnFlags::TRUNC) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "a message longer than 65536 octets",
        ));
    }
    let mut credentials = false;
    let mut attached = None;
    for message in control.drain() {
        match message {
            RecvAncillaryMessage::ScmCredentials(_) => credentials = true,
            RecvAncillaryMessage::ScmRights(mut descriptors) => attached = descriptors.next(),
            _ => {}
        }
    }
    if !credentials {
        return Ok(Received::Closed);
    }
    let data = Bytes::copy_from_slice(&buffer[..received.bytes]);
    Ok(Received::Message(Message { data, attached }))
}

fn send(fd: BorrowedFd<'_>, data: &[u8], attached: Option<BorrowedFd<'_>>) -> io::Result<()> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    let attached = attached.as_slice();
    if !attached.is_empty() {
        control.push(SendAncillaryMessage::ScmRights(attached));
    }
    rustix::net::sendmsg(fd, &[IoSlice::new(data)], &mut control, SendFlags::NOSIGNAL)?;
    Ok(())
}

#[cfg(test)]
mod tests;
