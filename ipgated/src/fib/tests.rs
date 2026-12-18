// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::io;
use std::net::Ipv4Addr;
use std::sync::Mutex;

use super::*;

#[derive(Default)]
struct Asked {
    next_hops: Mutex<Vec<Ipv4Addr>>,
    addresses: Mutex<usize>,
}

struct Table {
    routes: BTreeMap<Ipv4Addr, Ipv4Addr>,
    addresses: Vec<Address>,
    asked: Asked,
}

impl Kernel for Table {
    async fn next_hop(&self, destination: Ipv4Addr) -> io::Result<Ipv4Addr> {
        self.asked.next_hops.lock().unwrap().push(destination);
        Ok(self.routes.get(&destination).copied().unwrap_or(destination))
    }

    async fn addresses(&self) -> io::Result<Vec<Address>> {
        *self.asked.addresses.lock().unwrap() += 1;
        Ok(self.addresses.clone())
    }
}

const GATEWAY: Ipv4Addr = Ipv4Addr::new(44, 0, 0, 9);
const FAR: Ipv4Addr = Ipv4Addr::new(44, 1, 2, 3);

fn fib() -> Fib<Table> {
    Fib::new(Table {
        routes: BTreeMap::from([(FAR, GATEWAY)]),
        addresses: vec![Address { address: Ipv4Addr::new(44, 0, 0, 1), prefix: 24 }],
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
async fn the_addresses_are_asked_once_until_they_change() {
    let mut fib = fib();
    let ours = vec![Address { address: Ipv4Addr::new(44, 0, 0, 1), prefix: 24 }];
    assert_eq!(fib.addresses().await.unwrap(), ours);
    assert_eq!(fib.addresses().await.unwrap(), ours);
    assert_eq!(*fib.kernel().asked.addresses.lock().unwrap(), 1);
    fib.changed(Change::Addresses);
    fib.addresses().await.unwrap();
    assert_eq!(*fib.kernel().asked.addresses.lock().unwrap(), 2);
}

#[test]
fn an_address_says_whether_another_is_its_subnets_broadcast() {
    let ours = Address { address: Ipv4Addr::new(44, 0, 0, 1), prefix: 24 };
    assert!(ours.broadcast_is(Ipv4Addr::new(44, 0, 0, 255)));
    assert!(!ours.broadcast_is(Ipv4Addr::new(44, 0, 0, 254)));
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "makes a TUN device in a user and network namespace; tools/interop.sh runs it"]
async fn the_kernel_says_the_next_hop_and_the_devices_addresses() {
    if !urf::test_util::netns::inside(
        "fib::tests::the_kernel_says_the_next_hop_and_the_devices_addresses",
    ) {
        return;
    }
    let name = crate::config::Name::new("ipg0").unwrap();
    let _device = crate::device::Tun::open(&name, crate::device::Mtu::new(256).unwrap()).unwrap();
    let ip = |args: &[&str]| {
        assert!(std::process::Command::new("ip").args(args).status().unwrap().success())
    };
    ip(&["addr", "add", "44.0.0.1/24", "dev", "ipg0"]);
    ip(&["route", "add", "44.1.0.0/16", "via", "44.0.0.9", "dev", "ipg0"]);
    let (kernel, mut changes) = linux::Netlink::open(&name).await.unwrap();
    let mut fib = Fib::new(kernel);
    assert_eq!(fib.next_hop(FAR).await.unwrap(), GATEWAY);
    assert_eq!(fib.next_hop(Ipv4Addr::new(44, 0, 0, 7)).await.unwrap(), Ipv4Addr::new(44, 0, 0, 7));
    assert_eq!(
        fib.addresses().await.unwrap(),
        [Address { address: Ipv4Addr::new(44, 0, 0, 1), prefix: 24 }]
    );
    ip(&["route", "del", "44.1.0.0/16"]);
    fib.changed(changes.next().await.unwrap());
    assert_eq!(fib.next_hop(FAR).await.unwrap(), FAR);
}

#[test]
fn a_limited_multicast_or_subnet_directed_broadcast_is_a_broadcast() {
    let ours = [Address { address: Ipv4Addr::new(44, 0, 0, 1), prefix: 24 }];
    assert!(broadcast(Ipv4Addr::BROADCAST, &ours));
    assert!(broadcast(Ipv4Addr::new(224, 0, 0, 1), &ours));
    assert!(broadcast(Ipv4Addr::new(239, 255, 255, 250), &ours));
    assert!(broadcast(Ipv4Addr::new(44, 0, 0, 255), &ours));
    assert!(!broadcast(Ipv4Addr::new(44, 0, 0, 9), &ours));
    assert!(!broadcast(Ipv4Addr::new(44, 0, 1, 255), &ours));
}
