// SPDX-License-Identifier: ISC

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rax25_wire::Name;
use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags,
    SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketAddrUnix, SocketFlags, SocketType,
};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

const LONGEST: usize = 65_536;
const NOW: Timespec = Timespec { tv_sec: 0, tv_nsec: 0 };

pub(crate) struct Pair {
    pub(crate) name: Name,
    pub(crate) ours: End,
    pub(crate) program: OwnedFd,
}

pub(crate) struct End(AsyncFd<OwnedFd>);

#[derive(Debug)]
pub(crate) enum Received {
    Message(Message),
    Closed,
}

#[derive(Debug)]
pub(crate) struct Message {
    pub(crate) data: Vec<u8>,
    pub(crate) attached: Option<OwnedFd>,
}

impl Pair {
    pub(crate) fn new(name: Name) -> io::Result<Self> {
        let (ours, program) = rustix::net::socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )?;
        let address = SocketAddrUnix::new_abstract_name(name.to_string().as_bytes())?;
        rustix::net::bind(&program, &address)?;
        Ok(Self { name, ours: End::new(ours)?, program })
    }
}

impl End {
    pub(crate) fn new(fd: OwnedFd) -> io::Result<Self> {
        rustix::io::ioctl_fionbio(&fd, true)?;
        Ok(Self(unsafe { AsyncFd::register(fd) }?))
    }

    pub(crate) async fn receive(&self) -> io::Result<Received> {
        self.0.async_io(Interest::READABLE, |fd| receive(fd.as_fd())).await
    }

    pub(crate) async fn send(
        &self,
        data: &[u8],
        attached: Option<BorrowedFd<'_>>,
    ) -> io::Result<()> {
        self.0.async_io(Interest::WRITABLE, |fd| send(fd.as_fd(), data, attached)).await
    }
}

fn receive(fd: BorrowedFd<'_>) -> io::Result<Received> {
    let mut data = vec![0; LONGEST];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let mut buffers = [IoSliceMut::new(&mut data)];
    let received = rustix::net::recvmsg(fd, &mut buffers, &mut control, RecvFlags::CMSG_CLOEXEC)?;
    if received.flags.contains(ReturnFlags::TRUNC) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "a message longer than 65536 octets",
        ));
    }
    let attached = control.drain().find_map(|message| match message {
        RecvAncillaryMessage::ScmRights(mut descriptors) => descriptors.next(),
        _ => None,
    });
    if received.bytes == 0 && attached.is_none() && hung_up(fd)? {
        return Ok(Received::Closed);
    }
    data.truncate(received.bytes);
    Ok(Received::Message(Message { data, attached }))
}

fn hung_up(fd: BorrowedFd<'_>) -> io::Result<bool> {
    let mut polled = [PollFd::new(&fd, PollFlags::IN)];
    rustix::event::poll(&mut polled, Some(&NOW))?;
    Ok(polled[0].revents().contains(PollFlags::HUP))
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
