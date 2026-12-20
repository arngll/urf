// SPDX-License-Identifier: ISC

use std::net::{Ipv4Addr, UdpSocket};

use bytes::Bytes;

use super::*;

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

fn link() -> String {
    let shown = std::process::Command::new("ip").args(["-o", "link", "show", "ipg0"]).output();
    String::from_utf8(shown.unwrap().stdout).unwrap()
}

fn after(shown: &str, word: &str) -> Option<String> {
    shown.split_whitespace().skip_while(|at| *at != word).nth(1).map(str::to_owned)
}

fn carrier() -> bool {
    !link().contains("NO-CARRIER")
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

#[tokio::test]
#[ignore = "makes a TUN device in a user and network namespace; tools/interop.sh runs it"]
async fn a_tun_device_is_made_its_mtu_and_carrier_set_and_it_carries_packets() {
    if !urf::test_util::netns::inside(
        "device::tests::a_tun_device_is_made_its_mtu_and_carrier_set_and_it_carries_packets",
    ) {
        return;
    }
    let name = crate::config::Name::new("ipg0").unwrap();
    let device = Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tun).unwrap();
    assert_eq!(after(&link(), "mtu").as_deref(), Some("256"));
    device.set_carrier(false).unwrap();
    assert!(!carrier());
    device.set_carrier(true).unwrap();
    assert!(carrier());
    let added = std::process::Command::new("ip")
        .args(["addr", "add", "44.0.0.1/24", "dev", "ipg0"])
        .status()
        .unwrap();
    assert!(added.success());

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
#[ignore = "makes a TAP device in a user and network namespace; tools/interop.sh runs it"]
async fn a_tap_device_carries_its_hardware_address() {
    if !urf::test_util::netns::inside("device::tests::a_tap_device_carries_its_hardware_address") {
        return;
    }
    let name = Name::new("ipg0").unwrap();
    let address = crate::ethernet::Address([0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00]);
    let _device = Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tap(address)).unwrap();
    assert_eq!(after(&link(), "link/ether").as_deref(), Some("02:5c:ac:70:f8:00"));
}
