// SPDX-License-Identifier: ISC

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use urf::interface::Name;

use super::tests::{FAR, FAR6, GATEWAY, GATEWAY6, here, here6};
use super::*;
use crate::device::{Device, Kind, Mtu, Tun};
use crate::operator::{self, TUN};

#[cfg(target_os = "linux")]
async fn kernel(name: &Name) -> (linux::Netlink, linux::Changes) {
    linux::Netlink::open(name).await.unwrap()
}

#[cfg(not(target_os = "linux"))]
async fn kernel(name: &Name) -> (route::RouteSocket, route::Changes) {
    route::RouteSocket::open(name).unwrap()
}

#[tokio::test]
#[ignore = "makes a TUN device in a network of its own; tools/interop.sh runs it"]
async fn the_kernel_says_the_next_hop_and_the_devices_addresses() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse(TUN).unwrap();
    let _device = Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tun).unwrap();
    operator::add_address(TUN, "44.0.0.1/24");
    operator::add_route("44.1.0.0/16", "44.0.0.9");
    let (kernel, mut changes) = kernel(&name).await;
    let mut fib = Fib::new(kernel);
    assert_eq!(fib.next_hop(FAR).await.unwrap(), GATEWAY);
    let near = IpAddr::V4(Ipv4Addr::new(44, 0, 0, 7));
    assert_eq!(fib.next_hop(near).await.unwrap(), near);
    assert_eq!(ipv4_addresses(&mut fib).await, [here()]);
    operator::delete_route("44.1.0.0/16", "44.0.0.9");
    operator::add_route("44.1.0.0/16", "44.0.0.7");
    fib.changed(changes.next().await.unwrap());
    assert_eq!(fib.next_hop(FAR).await.unwrap(), near);
}

async fn ipv4_addresses<K: Kernel>(fib: &mut Fib<K>) -> Vec<Address> {
    let addresses = fib.addresses().await.unwrap();
    addresses.into_iter().filter(|ours| ours.address.is_ipv4()).collect()
}

#[tokio::test]
#[ignore = "makes a TUN device in a network of its own; tools/interop.sh runs it"]
async fn an_address_that_the_operator_gives_the_device_later_is_seen() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse(TUN).unwrap();
    let _device = Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tun).unwrap();
    let (kernel, mut changes) = kernel(&name).await;
    let mut fib = Fib::new(kernel);
    assert_eq!(ipv4_addresses(&mut fib).await, []);
    operator::add_address(TUN, "44.0.0.1/24");
    let seen = async {
        while ipv4_addresses(&mut fib).await.is_empty() {
            fib.changed(changes.next().await.unwrap());
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), seen).await.expect("seen in time");
    assert_eq!(ipv4_addresses(&mut fib).await, [here()]);
}

#[tokio::test]
#[ignore = "makes a TUN device in a network of its own; tools/interop.sh runs it"]
async fn the_kernel_says_an_ipv6_next_hop_and_the_devices_ipv6_addresses() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse(TUN).unwrap();
    let _device = Tun::open(&name, Mtu::new(1280).unwrap(), Kind::Tun).unwrap();
    operator::add_ipv6_address(TUN, "2001:db8::1/64");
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
#[ignore = "makes a TUN device in a network of its own; tools/interop.sh runs it"]
async fn the_device_holds_the_one_link_local_address_it_is_given() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse(TUN).unwrap();
    let device = Tun::open(&name, Mtu::new(1280).unwrap(), Kind::Tun).unwrap();
    device.set_carrier(true).unwrap();
    operator::add_ipv6_address(TUN, "fe80::1/64");
    let ours: Ipv6Addr = "fe80::5c:acff:fe70:f800".parse().unwrap();
    let (kernel, _changes) = kernel(&name).await;
    let mut fib = Fib::new(kernel);
    fib.own_link_local(ours).await.unwrap();
    fib.own_link_local(ours).await.unwrap();
    let held = Address { address: IpAddr::V6(ours), prefix: 64 };
    assert_eq!(fib.addresses().await.unwrap(), [held]);
    let near: IpAddr = "fe80::9".parse().unwrap();
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    assert_eq!(fib.next_hop(near).await.unwrap(), near);
}

#[cfg(target_os = "illumos")]
#[tokio::test]
#[ignore = "makes a TUN device in a network of its own; tools/interop.sh runs it"]
async fn the_ipv6_interface_has_the_devices_mtu_and_goes_with_the_device() {
    if !testkit::netns::inside() {
        return;
    }
    let mtu = |mtu| Mtu::new(mtu).unwrap();
    let hardware = crate::ethernet::Address([0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00]);
    for (name, kind) in [(TUN, Kind::Tun), (operator::TAP, Kind::Tap(hardware))] {
        let device = Tun::open(&Name::parse(name).unwrap(), mtu(1280), kind).unwrap();
        let (kernel, _changes) = kernel(&Name::parse(name).unwrap()).await;
        kernel.own_link_local("fe80::5c:acff:fe70:f800".parse().unwrap()).await.unwrap();
        assert_eq!(operator::ipv6_mtu(name).as_deref(), Some("1280"));
        device.set_mtu(mtu(1400)).unwrap();
        assert_eq!(operator::ipv6_mtu(name).as_deref(), Some("1400"));
        drop(device);
        assert_eq!(operator::ipv6_mtu(name), None);
    }
}

#[tokio::test]
#[ignore = "makes a TAP device in a network of its own; tools/interop.sh runs it"]
async fn a_tap_device_reaches_others_from_the_link_local_address_of_its_hardware_address() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse(operator::TAP).unwrap();
    let hardware = crate::ethernet::Address([0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00]);
    let device = Tun::open(&name, Mtu::new(1280).unwrap(), Kind::Tap(hardware)).unwrap();
    device.set_carrier(true).unwrap();
    let ours: Ipv6Addr = "fe80::5c:acff:fe70:f800".parse().unwrap();
    let (kernel, _changes) = kernel(&name).await;
    let mut fib = Fib::new(kernel);
    fib.own_link_local(ours).await.unwrap();
    let held = Address { address: IpAddr::V6(ours), prefix: 64 };
    assert_eq!(fib.addresses().await.unwrap(), [held]);
    let other = "fe80::8b:55ff:fe1b:6c00".parse().unwrap();
    assert_eq!(fib.next_hop(other).await.unwrap(), other);
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "makes a TAP device in a network of its own; tools/interop.sh runs it"]
async fn the_kernel_keeps_packet_radios_neighbor_times_for_the_device() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse(operator::TAP).unwrap();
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

#[cfg(any(target_os = "dragonfly", target_os = "freebsd", target_os = "netbsd"))]
#[tokio::test]
#[ignore = "makes a TAP device in a network of its own; tools/interop.sh runs it"]
async fn the_kernel_keeps_packet_radios_neighbor_time_for_the_device() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse(operator::TAP).unwrap();
    let address = crate::ethernet::Address([0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00]);
    let _device = Tun::open(&name, Mtu::new(1280).unwrap(), Kind::Tap(address)).unwrap();
    let (kernel, _changes) = kernel(&name).await;
    let mut fib = Fib::new(kernel);
    fib.pace_neighbors(Family::Ipv6).await.unwrap();
    let times = operator::neighbor_times(operator::TAP);
    assert!(times.contains("retrans=5s0ms"), "{times}");
}
