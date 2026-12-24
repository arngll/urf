// SPDX-License-Identifier: ISC

use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};

use tokio::net::UnixStream;

use crate::handover::{self, Record};

pub struct Passer(UnixStream);

impl Passer {
    pub fn pass(&self, number: u64, connection: BorrowedFd<'_>) -> io::Result<()> {
        handover::send(&self.0, number, connection)
    }
}

pub struct Passed(UnixStream);

impl Passed {
    pub(super) fn over(socket: OwnedFd) -> io::Result<Self> {
        handover::stream(socket).map(Self)
    }

    pub async fn next(&mut self) -> Option<Record> {
        loop {
            match handover::receive(&self.0).await {
                Ok(record) => return record,
                Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                    log::warn!("stationd passed {e}; refusing it");
                }
                Err(e) => {
                    log::warn!("cannot be passed any more descriptors: {e}");
                    return None;
                }
            }
        }
    }
}

pub fn pair() -> io::Result<(Passer, OwnedFd)> {
    let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
    Ok((Passer(handover::stream(ours.into())?), theirs.into()))
}

#[cfg(test)]
mod tests;
