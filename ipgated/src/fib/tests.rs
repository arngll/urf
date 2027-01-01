// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Mutex;

use super::*;

#[derive(Default)]
struct Asked {
    next_hops: Mutex<Vec<IpAddr>>,
    addresses: Mutex<usize>,
    owned: Mutex<Vec<Ipv6Addr>>,
    paced: Mutex<Vec<Family>>,
}

struct Table {
    routes: BTreeMap<IpAddr, IpAddr>,
    addresses: Vec<Address>,
    asked: Asked,
}

impl Kernel for Table {
    async fn next_hop(&self, destination: IpAddr) -> io::Result<IpAddr> {
        self.asked.next_hops.lock().unwrap().push(destination);
        Ok(self.routes.get(&destination).copied().unwrap_or(destination))
    }

    async fn addresses(&self) -> io::Result<Vec<Address>> {
        *self.asked.addresses.lock().unwrap() += 1;
        Ok(self.addresses.clone())
    }

    async fn own_link_local(&self, address: Ipv6Addr) -> io::Result<()> {
        self.asked.owned.lock().unwrap().push(address);
        Ok(())
    }

    async fn pace_neighbors(&self, family: Family) -> io::Result<()> {
        self.asked.paced.lock().unwrap().push(family);
        Ok(())
    }
}

pub(super) const GATEWAY: IpAddr = IpAddr::V4(Ipv4Addr::new(44, 0, 0, 9));
pub(super) const FAR: IpAddr = IpAddr::V4(Ipv4Addr::new(44, 1, 2, 3));
pub(super) const GATEWAY6: IpAddr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xDB8, 0, 0, 0, 0, 0, 9));
pub(super) const FAR6: IpAddr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xDB8, 1, 0, 0, 0, 0, 3));

pub(super) fn here() -> Address {
    Address { address: IpAddr::V4(Ipv4Addr::new(44, 0, 0, 1)), prefix: 24 }
}

pub(super) fn here6() -> Address {
    Address { address: IpAddr::V6(Ipv6Addr::new(0x2001, 0xDB8, 0, 0, 0, 0, 0, 1)), prefix: 64 }
}

fn fib() -> Fib<Table> {
    Fib::new(Table {
        routes: BTreeMap::from([(FAR, GATEWAY), (FAR6, GATEWAY6)]),
        addresses: vec![here(), here6()],
        asked: Asked::default(),
    })
}

#[tokio::test]
async fn a_next_hop_is_asked_once_and_kept() {
    let mut fib = fib();
    assert_eq!(fib.next_hop(FAR).await.unwrap(), GATEWAY);
    assert_eq!(fib.next_hop(FAR).await.unwrap(), GATEWAY);
    assert_eq!(*fib.kernel().asked.next_hops.lock().unwrap(), [FAR]);
}

#[tokio::test]
async fn a_route_change_forgets_every_next_hop_and_the_addresses() {
    let mut fib = fib();
    fib.next_hop(FAR).await.unwrap();
    fib.addresses().await.unwrap();
    fib.changed(Change::Routes);
    fib.next_hop(FAR).await.unwrap();
    fib.addresses().await.unwrap();
    assert_eq!(*fib.kernel().asked.next_hops.lock().unwrap(), [FAR, FAR]);
    assert_eq!(*fib.kernel().asked.addresses.lock().unwrap(), 2);
}

#[tokio::test]
async fn at_most_1024_next_hops_are_kept() {
    let mut fib = fib();
    let far = |n: u16| {
        let [high, low] = n.to_be_bytes();
        IpAddr::V4(Ipv4Addr::new(44, 2, high, low))
    };
    for n in 0..1024 {
        fib.next_hop(far(n)).await.unwrap();
    }
    fib.next_hop(far(0)).await.unwrap();
    assert_eq!(fib.kernel().asked.next_hops.lock().unwrap().len(), 1024);
    fib.next_hop(far(1024)).await.unwrap();
    fib.next_hop(far(0)).await.unwrap();
    assert_eq!(fib.kernel().asked.next_hops.lock().unwrap().len(), 1026);
}

#[tokio::test]
async fn the_addresses_are_asked_once_until_they_change() {
    let mut fib = fib();
    let ours = vec![here(), here6()];
    assert_eq!(fib.addresses().await.unwrap(), ours);
    assert_eq!(fib.addresses().await.unwrap(), ours);
    assert_eq!(*fib.kernel().asked.addresses.lock().unwrap(), 1);
    fib.changed(Change::Addresses);
    fib.addresses().await.unwrap();
    assert_eq!(*fib.kernel().asked.addresses.lock().unwrap(), 2);
}

#[test]
fn an_address_says_whether_another_is_its_subnets_broadcast() {
    assert!(here().broadcast_is(Ipv4Addr::new(44, 0, 0, 255)));
    assert!(!here().broadcast_is(Ipv4Addr::new(44, 0, 0, 254)));
    assert!(!here6().broadcast_is(Ipv4Addr::new(44, 0, 0, 255)));
}

#[test]
fn a_subnet_of_31_or_32_bits_has_no_broadcast() {
    let at = |prefix| Address { address: IpAddr::V4(Ipv4Addr::new(44, 0, 0, 0)), prefix };
    assert!(at(30).broadcast_is(Ipv4Addr::new(44, 0, 0, 3)));
    assert!(!at(31).broadcast_is(Ipv4Addr::new(44, 0, 0, 1)));
    assert!(!at(32).broadcast_is(Ipv4Addr::new(44, 0, 0, 0)));
}

#[test]
fn a_limited_multicast_or_subnet_directed_broadcast_is_a_broadcast() {
    let ours = [here(), here6()];
    assert!(broadcast(Ipv4Addr::BROADCAST, &ours));
    assert!(broadcast(Ipv4Addr::new(224, 0, 0, 1), &ours));
    assert!(broadcast(Ipv4Addr::new(239, 255, 255, 250), &ours));
    assert!(broadcast(Ipv4Addr::new(44, 0, 0, 255), &ours));
    assert!(!broadcast(Ipv4Addr::new(44, 0, 0, 9), &ours));
    assert!(!broadcast(Ipv4Addr::new(44, 0, 1, 255), &ours));
}

#[tokio::test]
async fn ipv6_next_hops_and_addresses_are_kept_alike() {
    let mut fib = fib();
    assert_eq!(fib.next_hop(FAR6).await.unwrap(), GATEWAY6);
    assert_eq!(fib.next_hop(FAR6).await.unwrap(), GATEWAY6);
    let near = IpAddr::V6(Ipv6Addr::new(0x2001, 0xDB8, 0, 0, 0, 0, 0, 7));
    assert_eq!(fib.next_hop(near).await.unwrap(), near);
    assert_eq!(*fib.kernel().asked.next_hops.lock().unwrap(), [FAR6, near]);
    assert_eq!(fib.addresses().await.unwrap(), [here(), here6()]);
}

#[tokio::test]
async fn owning_the_link_local_asks_the_kernel_and_forgets_the_addresses() {
    let mut fib = fib();
    let ours: Ipv6Addr = "fe80::5c:acff:fe70:f800".parse().unwrap();
    fib.addresses().await.unwrap();
    fib.own_link_local(ours).await.unwrap();
    assert_eq!(*fib.kernel().asked.owned.lock().unwrap(), [ours]);
    fib.addresses().await.unwrap();
    assert_eq!(*fib.kernel().asked.addresses.lock().unwrap(), 2);
}

#[tokio::test]
async fn pacing_the_neighbors_asks_the_kernel() {
    let mut fib = fib();
    fib.pace_neighbors(Family::Ipv6).await.unwrap();
    assert_eq!(*fib.kernel().asked.paced.lock().unwrap(), [Family::Ipv6]);
}
