// SPDX-License-Identifier: ISC

use std::io;
use std::path::Path;

use tokio::sync::watch;
use urf::packet;

use crate::socket::Table;

pub(crate) fn attach(_daemon: &urf::dial::Address) -> watch::Receiver<Option<packet::Handle>> {
    watch::channel(None).1
}

pub(crate) fn start(
    _path: &Path,
    _packetd: watch::Receiver<Option<packet::Handle>>,
) -> io::Result<Table> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests;
