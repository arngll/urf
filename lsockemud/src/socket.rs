// SPDX-License-Identifier: ISC

use rax25_wire::{Family, Kind, Name, Reply, Request};
use rustix::io::Errno;

mod handle;
mod table;

pub(crate) use handle::Handle;
pub(crate) use table::Table;

self_cell::self_cell!(
    pub(crate) struct Asked {
        owner: Vec<u8>,
        #[covariant]
        dependent: Request,
    }
);

impl Asked {
    pub(crate) fn read(message: Vec<u8>) -> Result<Self, rax25_wire::Error> {
        Self::try_new(message, |message| Request::read(message))
    }

    pub(crate) fn request(&self) -> &Request<'_> {
        self.borrow_dependent()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Socket {
    pub(crate) family: Family,
    pub(crate) kind: Kind,
    pub(crate) protocol: Option<Protocol>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Protocol {
    Pid(u8),
    Frames(Frames),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Frames {
    Ax25,
    All,
}

impl Socket {
    pub(crate) fn create(_domain: i32, _kind: i32, _protocol: i32) -> Result<Self, Errno> {
        Err(Errno::NOSYS)
    }

    pub(crate) fn named(&self, number: u64) -> Name {
        Name { family: self.family, kind: self.kind, number }
    }
}

pub(crate) fn answer(_request: &Request<'_>) -> Reply<'static> {
    failed(Errno::NOSYS)
}

pub(crate) fn failed(errno: Errno) -> Reply<'static> {
    Reply::Failed { errno: errno.raw_os_error() }
}

#[cfg(test)]
mod tests;
