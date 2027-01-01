// SPDX-License-Identifier: ISC

use std::io;

#[cfg(target_os = "linux")]
use std::os::fd::AsFd;

use bytes::Bytes;
use urf::interface::Name;

const LARGEST: usize = 65_535;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mtu(u16);

impl Mtu {
    pub(crate) const LEAST: u16 = 68;

    pub(crate) fn new(mtu: u16) -> Option<Self> {
        (mtu >= Self::LEAST).then_some(Self(mtu))
    }

    pub(crate) fn get(self) -> u16 {
        self.0
    }
}

pub(crate) trait Device {
    fn read(&self) -> impl Future<Output = io::Result<Bytes>> + Send;
    fn write(&self, packet: &[u8]) -> impl Future<Output = io::Result<()>> + Send;
    fn set_mtu(&self, mtu: Mtu) -> io::Result<()>;
    fn set_carrier(&self, on: bool) -> io::Result<()>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Tun,
    Tap(crate::ethernet::Address),
}

#[cfg(target_os = "freebsd")]
mod freebsd;

#[cfg(target_os = "illumos")]
mod illumos;

#[cfg(target_os = "illumos")]
type Opened = illumos::Opened;

#[cfg(all(unix, not(target_os = "illumos")))]
type Opened = tun_rs::AsyncDevice;

#[cfg(unix)]
pub(crate) struct Tun(Opened);

#[cfg(target_os = "illumos")]
impl Tun {
    pub(crate) fn open(name: &Name, mtu: Mtu, kind: Kind) -> io::Result<Self> {
        Opened::open(name, mtu, kind).map(Self)
    }
}

#[cfg(target_os = "freebsd")]
impl Tun {
    pub(crate) fn open(name: &Name, mtu: Mtu, kind: Kind) -> io::Result<Self> {
        freebsd::open(name, mtu, kind).map(Self)
    }
}

#[cfg(target_os = "linux")]
impl Tun {
    pub(crate) fn open(name: &Name, mtu: Mtu, kind: Kind) -> io::Result<Self> {
        let device = builder(name, mtu, kind).build_async().map_err(other_kind)?;
        device.persist()?;
        Ok(Self(device))
    }
}

#[cfg(all(unix, not(any(target_os = "freebsd", target_os = "illumos", target_os = "linux"))))]
impl Tun {
    pub(crate) fn open(name: &Name, mtu: Mtu, kind: Kind) -> io::Result<Self> {
        builder(name, mtu, kind).build_async().map(Self)
    }
}

#[cfg(all(unix, not(any(target_os = "freebsd", target_os = "illumos"))))]
fn builder(name: &Name, mtu: Mtu, kind: Kind) -> tun_rs::DeviceBuilder {
    let builder = tun_rs::DeviceBuilder::new()
        .name(name.as_str())
        .mtu(mtu.get())
        .enable(true)
        .packet_information(false);
    match kind {
        Kind::Tun => builder,
        Kind::Tap(address) => builder.layer(tun_rs::Layer::L2).mac_addr(address.0),
    }
}

#[cfg(target_os = "linux")]
fn other_kind(why: io::Error) -> io::Error {
    if why.kind() != io::ErrorKind::InvalidInput {
        return why;
    }
    let told = "a device of that name is of the other kind, TUN or TAP; remove it first";
    io::Error::new(io::ErrorKind::InvalidInput, format!("{why}: {told}"))
}

#[cfg(target_os = "linux")]
const TUNSETCARRIER: rustix::ioctl::Opcode =
    rustix::ioctl::opcode::write::<rustix::ffi::c_int>(b'T', 226);

#[cfg(unix)]
impl Device for Tun {
    async fn read(&self) -> io::Result<Bytes> {
        let mut buffer = vec![0; LARGEST];
        let length = self.0.recv(&mut buffer).await?;
        buffer.truncate(length);
        Ok(Bytes::from(buffer))
    }

    async fn write(&self, packet: &[u8]) -> io::Result<()> {
        self.0.send(packet).await.map(drop)
    }

    fn set_mtu(&self, mtu: Mtu) -> io::Result<()> {
        self.0.set_mtu(mtu.get())
    }

    #[cfg(target_os = "linux")]
    fn set_carrier(&self, on: bool) -> io::Result<()> {
        // SAFETY: `TUNSETCARRIER` takes a pointer to an `int`, which is what
        // `Setter` passes for a `c_int`, and the kernel only reads it. `self.0`
        // is an open TUN or TAP device, which is what the request is for.
        unsafe {
            let carrier =
                rustix::ioctl::Setter::<TUNSETCARRIER, rustix::ffi::c_int>::new(on.into());
            rustix::ioctl::ioctl(self.0.as_fd(), carrier)
        }
        .map_err(io::Error::from)
    }

    #[cfg(not(target_os = "linux"))]
    fn set_carrier(&self, _on: bool) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
pub(crate) struct Memory {
    from_kernel: tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<Bytes>>,
    kernel: std::sync::Arc<std::sync::Mutex<Seen>>,
}

#[cfg(test)]
#[derive(Default)]
struct Seen {
    refuses_writes: bool,
    received: Vec<Bytes>,
    mtu: Option<u16>,
    carriers: Vec<bool>,
}

#[cfg(test)]
pub(crate) struct Kernel {
    sends: tokio::sync::mpsc::UnboundedSender<Bytes>,
    seen: std::sync::Arc<std::sync::Mutex<Seen>>,
}

#[cfg(test)]
impl Memory {
    pub(crate) fn new() -> (Self, Kernel) {
        let (sends, from_kernel) = tokio::sync::mpsc::unbounded_channel();
        let seen = std::sync::Arc::default();
        let device = Self {
            from_kernel: tokio::sync::Mutex::new(from_kernel),
            kernel: std::sync::Arc::clone(&seen),
        };
        (device, Kernel { sends, seen })
    }

    fn seen(&self) -> std::sync::MutexGuard<'_, Seen> {
        self.kernel.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
impl Device for Memory {
    async fn read(&self) -> io::Result<Bytes> {
        let mut from_kernel = self.from_kernel.lock().await;
        from_kernel.recv().await.ok_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))
    }

    async fn write(&self, packet: &[u8]) -> io::Result<()> {
        let mut seen = self.seen();
        if seen.refuses_writes {
            return Err(io::Error::from(io::ErrorKind::BrokenPipe));
        }
        seen.received.push(Bytes::copy_from_slice(packet));
        Ok(())
    }

    fn set_mtu(&self, mtu: Mtu) -> io::Result<()> {
        self.seen().mtu = Some(mtu.get());
        Ok(())
    }

    fn set_carrier(&self, on: bool) -> io::Result<()> {
        self.seen().carriers.push(on);
        Ok(())
    }
}

#[cfg(test)]
impl Kernel {
    pub(crate) fn sends(&self, packet: Bytes) {
        let _ = self.sends.send(packet);
    }

    fn seen(&self) -> std::sync::MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn refuses_writes(&self) {
        self.seen().refuses_writes = true;
    }

    pub(crate) fn received(&self) -> Vec<Bytes> {
        std::mem::take(&mut self.seen().received)
    }

    pub(crate) fn mtu(&self) -> Option<u16> {
        self.seen().mtu
    }

    pub(crate) fn carrier(&self) -> Option<bool> {
        self.seen().carriers.last().copied()
    }

    pub(crate) fn carriers(&self) -> Vec<bool> {
        self.seen().carriers.clone()
    }
}

#[cfg(test)]
mod tests;

#[cfg(all(test, any(target_os = "freebsd", target_os = "linux", target_os = "openbsd")))]
mod kernel_tests;
