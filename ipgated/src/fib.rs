// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(any(
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "macos",
    target_os = "illumos"
))]
pub(crate) mod route;

const MOST_NEXT_HOPS: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Address {
    pub(crate) address: IpAddr,
    pub(crate) prefix: u8,
}

impl Address {
    pub(crate) fn broadcast_is(self, other: Ipv4Addr) -> bool {
        let IpAddr::V4(address) = self.address else { return false };
        let host = u32::MAX.checked_shr(u32::from(self.prefix)).unwrap_or(0);
        u32::from(address) | host == u32::from(other) && host > 1
    }
}

pub(crate) fn broadcast(destination: Ipv4Addr, ours: &[Address]) -> bool {
    destination.is_broadcast()
        || destination.is_multicast()
        || ours.iter().any(|address| address.broadcast_is(destination))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    Routes,
    Addresses,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Family {
    Ipv4,
    Ipv6,
}

pub(crate) trait Kernel {
    fn next_hop(&self, destination: IpAddr) -> impl Future<Output = io::Result<IpAddr>> + Send;
    fn addresses(&self) -> impl Future<Output = io::Result<Vec<Address>>> + Send;
    fn own_link_local(&self, address: Ipv6Addr) -> impl Future<Output = io::Result<()>> + Send;
    fn pace_neighbors(&self, family: Family) -> impl Future<Output = io::Result<()>> + Send;
}

pub(crate) trait Changes {
    fn next(&mut self) -> impl Future<Output = Option<Change>> + Send;
}

pub(crate) struct Fib<K> {
    kernel: K,
    next_hops: HashMap<IpAddr, IpAddr>,
    addresses: Option<Vec<Address>>,
}

impl<K: Kernel> Fib<K> {
    pub(crate) fn new(kernel: K) -> Self {
        Self { kernel, next_hops: HashMap::new(), addresses: None }
    }

    pub(crate) async fn next_hop(&mut self, destination: IpAddr) -> io::Result<IpAddr> {
        if let Some(&hop) = self.next_hops.get(&destination) {
            return Ok(hop);
        }
        let hop = self.kernel.next_hop(destination).await?;
        self.keep(destination, hop);
        Ok(hop)
    }

    fn keep(&mut self, destination: IpAddr, hop: IpAddr) {
        if self.next_hops.len() == MOST_NEXT_HOPS {
            self.next_hops.clear();
        }
        self.next_hops.insert(destination, hop);
    }

    pub(crate) async fn addresses(&mut self) -> io::Result<Vec<Address>> {
        if let Some(addresses) = &self.addresses {
            return Ok(addresses.clone());
        }
        let addresses = self.kernel.addresses().await?;
        self.addresses = Some(addresses.clone());
        Ok(addresses)
    }

    pub(crate) async fn own_link_local(&mut self, address: Ipv6Addr) -> io::Result<()> {
        self.kernel.own_link_local(address).await?;
        self.addresses = None;
        Ok(())
    }

    pub(crate) async fn pace_neighbors(&mut self, family: Family) -> io::Result<()> {
        self.kernel.pace_neighbors(family).await
    }

    pub(crate) fn changed(&mut self, change: Change) {
        self.addresses = None;
        if change == Change::Routes {
            self.next_hops.clear();
        }
    }

    #[cfg(test)]
    pub(crate) fn kernel(&self) -> &K {
        &self.kernel
    }
}

#[cfg(test)]
mod tests;

#[cfg(all(
    test,
    any(
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "illumos",
        target_os = "linux",
        target_os = "netbsd",
        target_os = "openbsd"
    )
))]
mod kernel_tests;
