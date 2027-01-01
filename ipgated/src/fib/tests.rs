// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Mutex;

#[cfg(any(target_os = "freebsd", target_os = "linux"))]
use urf::interface::Name;

use super::*;
#[cfg(any(target_os = "freebsd", target_os = "linux"))]
use crate::device::{Device, Kind, Mtu, Tun};
#[cfg(any(target_os = "freebsd", target_os = "linux"))]
use crate::operator;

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

#[cfg(target_os = "linux")]
async fn kernel(name: &Name) -> (linux::Netlink, linux::Changes) {
    linux::Netlink::open(name).await.unwrap()
}

#[cfg(target_os = "freebsd")]
async fn kernel(name: &Name) -> (route::RouteSocket, route::Changes) {
    route::RouteSocket::open(name).unwrap()
}

const GATEWAY: IpAddr = IpAddr::V4(Ipv4Addr::new(44, 0, 0, 9));
const FAR: IpAddr = IpAddr::V4(Ipv4Addr::new(44, 1, 2, 3));
const GATEWAY6: IpAddr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xDB8, 0, 0, 0, 0, 0, 9));
const FAR6: IpAddr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xDB8, 1, 0, 0, 0, 0, 3));

fn here() -> Address {
    Address { address: IpAddr::V4(Ipv4Addr::new(44, 0, 0, 1)), prefix: 24 }
}

fn here6() -> Address {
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
async fn a_route_change_forgets_every_next_hop() {
    let mut fib = fib();
    fib.next_hop(FAR).await.unwrap();
    fib.changed(Change::Routes);
    fib.next_hop(FAR).await.unwrap();
    assert_eq!(*fib.kernel().asked.next_hops.lock().unwrap(), [FAR, FAR]);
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

#[cfg(any(target_os = "freebsd", target_os = "linux"))]
#[tokio::test]
#[ignore = "makes a TUN device in a network of its own; tools/interop.sh runs it"]
async fn the_kernel_says_the_next_hop_and_the_devices_addresses() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse("ipg0").unwrap();
    let _device = Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tun).unwrap();
    operator::add_address("ipg0", "44.0.0.1/24");
    operator::add_route("44.1.0.0/16", "44.0.0.9");
    let (kernel, mut changes) = kernel(&name).await;
    let mut fib = Fib::new(kernel);
    assert_eq!(fib.next_hop(FAR).await.unwrap(), GATEWAY);
    let near = IpAddr::V4(Ipv4Addr::new(44, 0, 0, 7));
    assert_eq!(fib.next_hop(near).await.unwrap(), near);
    assert_eq!(fib.addresses().await.unwrap(), [here()]);
    operator::delete_route("44.1.0.0/16");
    operator::add_route("44.1.0.0/16", "44.0.0.7");
    fib.changed(changes.next().await.unwrap());
    assert_eq!(fib.next_hop(FAR).await.unwrap(), near);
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

#[cfg(any(target_os = "freebsd", target_os = "linux"))]
#[tokio::test]
#[ignore = "makes a TUN device in a network of its own; tools/interop.sh runs it"]
async fn the_kernel_says_an_ipv6_next_hop_and_the_devices_ipv6_addresses() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse("ipg0").unwrap();
    let _device = Tun::open(&name, Mtu::new(1280).unwrap(), Kind::Tun).unwrap();
    operator::add_ipv6_address("ipg0", "2001:db8::1/64");
    operator::add_ipv6_route("2001:db8:1::/48", "2001:db8::9");
    let (kernel, _changes) = kernel(&name).await;
    let mut fib = Fib::new(kernel);
    assert_eq!(fib.next_hop(FAR6).await.unwrap(), GATEWAY6);
    let near = IpAddr::V6(Ipv6Addr::new(0x2001, 0xDB8, 0, 0, 0, 0, 0, 7));
    assert_eq!(fib.next_hop(near).await.unwrap(), near);
    let addresses = fib.addresses().await.unwrap();
    let global: Vec<_> = addresses
        .into_iter()
        .filter(|ours| !matches!(ours.address, IpAddr::V6(at) if at.is_unicast_link_local()))
        .collect();
    assert_eq!(global, [here6()]);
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

#[cfg(any(target_os = "freebsd", target_os = "linux"))]
#[tokio::test]
#[ignore = "makes a TUN device in a network of its own; tools/interop.sh runs it"]
async fn the_device_holds_the_one_link_local_address_it_is_given() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse("ipg0").unwrap();
    let device = Tun::open(&name, Mtu::new(1280).unwrap(), Kind::Tun).unwrap();
    device.set_carrier(true).unwrap();
    operator::add_ipv6_address("ipg0", "fe80::1/64");
    let ours: Ipv6Addr = "fe80::5c:acff:fe70:f800".parse().unwrap();
    let (kernel, _changes) = kernel(&name).await;
    let mut fib = Fib::new(kernel);
    fib.own_link_local(ours).await.unwrap();
    fib.own_link_local(ours).await.unwrap();
    let held = Address { address: IpAddr::V6(ours), prefix: 64 };
    assert_eq!(fib.addresses().await.unwrap(), [held]);
}

#[tokio::test]
async fn pacing_the_neighbors_asks_the_kernel() {
    let mut fib = fib();
    fib.pace_neighbors(Family::Ipv6).await.unwrap();
    assert_eq!(*fib.kernel().asked.paced.lock().unwrap(), [Family::Ipv6]);
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "makes a TAP device in a network of its own; tools/interop.sh runs it"]
async fn the_kernel_keeps_packet_radios_neighbor_times_for_the_device() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse("ipg0").unwrap();
    let address = crate::ethernet::Address([0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00]);
    let mtu = |mtu| Mtu::new(mtu).unwrap();
    let kind = Kind::Tap(address);
    let device = Tun::open(&name, mtu(256), kind).unwrap();
    let (kernel, _changes) = kernel(&name).await;
    let mut fib = Fib::new(kernel);
    let kept = |family: &str| {
        ["retrans_time_ms", "ucast_solicit", "mcast_solicit", "unres_qlen"].map(|what| {
            let path = format!("/proc/sys/net/{family}/neigh/ipg0/{what}");
            std::fs::read_to_string(path).unwrap().trim().to_owned()
        })
    };
    fib.pace_neighbors(Family::Ipv4).await.unwrap();
    assert_eq!(kept("ipv4"), ["5000", "3", "3", "1"]);
    device.set_mtu(mtu(1280)).unwrap();
    fib.pace_neighbors(Family::Ipv6).await.unwrap();
    assert_eq!(kept("ipv6"), ["5000", "3", "3", "1"]);
}

#[cfg(target_os = "freebsd")]
#[tokio::test]
#[ignore = "makes a TAP device in a network of its own; tools/interop.sh runs it"]
async fn the_kernel_keeps_packet_radios_neighbor_time_for_the_device() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse("ipg0").unwrap();
    let address = crate::ethernet::Address([0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00]);
    let _device = Tun::open(&name, Mtu::new(1280).unwrap(), Kind::Tap(address)).unwrap();
    let (kernel, _changes) = kernel(&name).await;
    let mut fib = Fib::new(kernel);
    fib.pace_neighbors(Family::Ipv6).await.unwrap();
    let times = operator::neighbor_times("ipg0");
    assert!(times.contains("retrans=5s0ms"), "{times}");
}
