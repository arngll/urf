// SPDX-License-Identifier: ISC

use std::net::{Ipv4Addr, UdpSocket};

use bytes::Bytes;

use super::*;
#[cfg(any(target_os = "freebsd", target_os = "linux"))]
use crate::operator;

#[tokio::test]
async fn what_the_kernel_sends_is_read_and_what_is_written_reaches_the_kernel() {
    let (device, kernel) = Memory::new();
    kernel.sends(Bytes::from_static(b"to the air"));
    assert_eq!(device.read().await.unwrap(), Bytes::from_static(b"to the air"));
    device.write(b"from the air").await.unwrap();
    assert_eq!(kernel.received(), vec![Bytes::from_static(b"from the air")]);
}

#[test]
fn the_carrier_and_mtu_set_are_what_the_kernel_sees() {
    let (device, kernel) = Memory::new();
    device.set_mtu(Mtu::new(256).unwrap()).unwrap();
    device.set_carrier(false).unwrap();
    assert_eq!((kernel.mtu(), kernel.carrier()), (Some(256), Some(false)));
}

#[test]
fn an_mtu_below_the_kernels_least_is_no_mtu() {
    assert_eq!(Mtu::new(67), None);
    assert_eq!(Mtu::new(68).map(Mtu::get), Some(68));
}

fn checksum(bytes: &[u8]) -> [u8; 2] {
    let mut sum: u32 =
        bytes.chunks(2).map(|p| u32::from(p[0]) << 8 | u32::from(*p.get(1).unwrap_or(&0))).sum();
    while sum > 0xFFFF {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    (!(sum as u16)).to_be_bytes()
}

fn udp(from: Ipv4Addr, to: Ipv4Addr, ports: (u16, u16), payload: &[u8]) -> Vec<u8> {
    let total = (20 + 8 + payload.len()) as u16;
    let mut ip = vec![0x45, 0, 0, 0, 0, 0, 0x40, 0, 64, 17, 0, 0];
    ip[2..4].copy_from_slice(&total.to_be_bytes());
    ip.extend_from_slice(&from.octets());
    ip.extend_from_slice(&to.octets());
    let sum = checksum(&ip);
    ip[10..12].copy_from_slice(&sum);
    ip.extend_from_slice(&ports.0.to_be_bytes());
    ip.extend_from_slice(&ports.1.to_be_bytes());
    ip.extend_from_slice(&((8 + payload.len()) as u16).to_be_bytes());
    ip.extend_from_slice(&[0, 0]);
    ip.extend_from_slice(payload);
    ip
}

#[cfg(any(target_os = "freebsd", target_os = "linux"))]
#[tokio::test]
#[ignore = "makes a TUN device in a network of its own; tools/interop.sh runs it"]
async fn a_tun_device_is_made_its_mtu_is_set_and_it_carries_packets() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse("ipg0").unwrap();
    let device = Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tun).unwrap();
    assert_eq!(operator::mtu("ipg0"), "256");
    operator::add_address("ipg0", "44.0.0.1/24");

    let socket = UdpSocket::bind("44.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    socket.send_to(b"hi", "44.0.0.9:9").unwrap();
    let sent = loop {
        let packet = device.read().await.unwrap();
        if packet.len() > 20 && packet[9] == 17 {
            break packet;
        }
    };
    assert_eq!((&sent[16..20], &sent[sent.len() - 2..]), (&[44, 0, 0, 9][..], &b"hi"[..]));

    device
        .write(&udp(Ipv4Addr::new(44, 0, 0, 9), Ipv4Addr::new(44, 0, 0, 1), (9, port), b"ho"))
        .await
        .unwrap();
    let mut heard = [0; 16];
    let (n, from) = socket.recv_from(&mut heard).unwrap();
    assert_eq!((&heard[..n], from.to_string()), (&b"ho"[..], "44.0.0.9:9".to_owned()));
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "makes a TUN device in a network of its own; tools/interop.sh runs it"]
async fn the_kernel_sees_the_carrier_that_is_set() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse("ipg0").unwrap();
    let device = Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tun).unwrap();
    device.set_carrier(false).unwrap();
    assert!(!operator::carrier("ipg0"));
    device.set_carrier(true).unwrap();
    assert!(operator::carrier("ipg0"));
}

#[cfg(target_os = "freebsd")]
#[tokio::test]
#[ignore = "makes a TUN device in a network of its own; tools/interop.sh runs it"]
async fn a_name_another_interface_has_is_refused() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse("ipg0").unwrap();
    let _device = Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tun).unwrap();
    let again = Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tun);
    assert_eq!(again.err().map(|why| why.kind()), Some(io::ErrorKind::AlreadyExists));
}

#[cfg(any(target_os = "freebsd", target_os = "linux"))]
#[tokio::test]
#[ignore = "makes a TAP device in a network of its own; tools/interop.sh runs it"]
async fn a_tap_device_carries_its_hardware_address() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse("ipg0").unwrap();
    let address = crate::ethernet::Address([0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00]);
    let _device = Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tap(address)).unwrap();
    assert_eq!(operator::hardware_address("ipg0"), "02:5c:ac:70:f8:00");
}
