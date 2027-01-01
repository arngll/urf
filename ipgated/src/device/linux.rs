// SPDX-License-Identifier: ISC

use std::io;

use tun_rs::AsyncDevice;
use urf::interface::Name;

use super::{Kind, Mtu, builder};

pub(super) type Opened = AsyncDevice;

pub(super) fn open(name: &Name, mtu: Mtu, kind: Kind) -> io::Result<Opened> {
    let device = builder(name, kind).mtu(mtu.get()).build_async().map_err(other_kind)?;
    device.persist()?;
    Ok(device)
}

fn other_kind(why: io::Error) -> io::Error {
    if why.kind() != io::ErrorKind::InvalidInput {
        return why;
    }
    let told = "a device of that name is of the other kind, TUN or TAP; remove it first";
    io::Error::new(io::ErrorKind::InvalidInput, format!("{why}: {told}"))
}
