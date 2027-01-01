// SPDX-License-Identifier: ISC

use std::io;

use tun_rs::AsyncDevice;
use urf::interface::Name;

use super::{Kind, Mtu, builder};

pub(super) type Opened = AsyncDevice;

pub(super) fn open(name: &Name, mtu: Mtu, kind: Kind) -> io::Result<Opened> {
    builder(name, kind).mtu(mtu.get()).build_async()
}
