// SPDX-License-Identifier: ISC

use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};

use rax25_wire::Name;
use tokio::io::unix::AsyncFd;

pub(crate) struct Pair {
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
    pub(crate) fn new(_name: &Name) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

impl End {
    pub(crate) fn new(fd: OwnedFd) -> io::Result<Self> {
        Ok(Self(unsafe { AsyncFd::register(fd) }?))
    }

    pub(crate) async fn receive(&self) -> io::Result<Received> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(crate) async fn send(
        &self,
        _data: &[u8],
        _attached: Option<BorrowedFd<'_>>,
    ) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(test)]
mod tests;
