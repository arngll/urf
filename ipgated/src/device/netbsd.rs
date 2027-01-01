// SPDX-License-Identifier: ISC

use std::io;

use tun_rs::AsyncDevice;
use urf::interface::Name;

use super::{Kind, Mtu, builder};

const LEAST_TUN_MTU: u16 = 576;

pub(super) struct Opened {
    device: AsyncDevice,
    least: u16,
}

pub(super) fn open(name: &Name, mtu: Mtu, kind: Kind) -> io::Result<Opened> {
    let least = match kind {
        Kind::Tun => LEAST_TUN_MTU,
        Kind::Tap(_) => Mtu::LEAST,
    };
    let builder = builder(name, kind).mtu(mtu.get().max(least));
    Ok(Opened { device: builder.build_async()?, least })
}

impl Opened {
    pub(super) async fn recv(&self, buffer: &mut [u8]) -> io::Result<usize> {
        self.device.recv(buffer).await
    }

    pub(super) async fn send(&self, packet: &[u8]) -> io::Result<usize> {
        self.device.send(packet).await
    }

    pub(super) fn set_mtu(&self, mtu: u16) -> io::Result<()> {
        self.device.set_mtu(mtu.max(self.least))
    }
}
