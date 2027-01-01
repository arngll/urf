// SPDX-License-Identifier: ISC

use std::net::{Ipv4Addr, UdpSocket};

use super::*;
use crate::operator::{self, TAP, TUN};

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
#[ignore = "makes a TUN device in a network of its own; tools/interop.sh runs it"]
async fn a_tun_device_is_made_its_mtu_is_set_and_it_carries_packets() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse(TUN).unwrap();
    let device = Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tun).unwrap();
    let least = if cfg!(target_os = "netbsd") { "576" } else { "256" };
    assert_eq!(operator::mtu(TUN), least);
    operator::add_address(TUN, "44.0.0.1/24");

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

#[tokio::test]
#[ignore = "makes a TUN device in a network of its own; tools/interop.sh runs it"]
async fn a_device_opens_again_after_the_process_that_had_it_was_killed() {
    const DIES: &str = "URF_IPGATED_TEST_DIES";
    if !testkit::netns::inside() {
        return;
    }
    let open = || Tun::open(&Name::parse(TUN).unwrap(), Mtu::new(256).unwrap(), Kind::Tun);
    if std::env::var_os(DIES).is_some() {
        let _device = open().unwrap();
        rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::KILL)
            .unwrap();
        std::future::pending::<()>().await;
    }
    let name = std::thread::current().name().unwrap().to_owned();
    let killed = std::process::Command::new(std::env::current_exe().unwrap())
        .args([&name, "--exact", "--include-ignored"])
        .env(DIES, "1")
        .status()
        .unwrap();
    assert_eq!(std::os::unix::process::ExitStatusExt::signal(&killed), Some(9));
    open().unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "makes a TUN device in a network of its own; tools/interop.sh runs it"]
async fn the_kernel_sees_the_carrier_that_is_set() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse(TUN).unwrap();
    let device = Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tun).unwrap();
    device.set_carrier(false).unwrap();
    assert!(!operator::carrier(TUN));
    device.set_carrier(true).unwrap();
    assert!(operator::carrier(TUN));
}

#[cfg(target_os = "freebsd")]
#[tokio::test]
#[ignore = "makes a TUN device in a network of its own; tools/interop.sh runs it"]
async fn a_name_another_interface_has_is_refused() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse(TUN).unwrap();
    let _device = Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tun).unwrap();
    let again = Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tun);
    assert_eq!(again.err().map(|why| why.kind()), Some(io::ErrorKind::AlreadyExists));
}

#[cfg(target_os = "dragonfly")]
#[tokio::test]
#[ignore = "makes a TUN device in a network of its own; tools/interop.sh runs it"]
async fn a_device_that_an_earlier_run_left_is_opened_again() {
    if !testkit::netns::inside() {
        return;
    }
    operator::create(TUN);
    let name = Name::parse(TUN).unwrap();
    let _device = Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tun).unwrap();
    let again = Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tun);
    assert_eq!(again.err().map(|why| why.kind()), Some(io::ErrorKind::ResourceBusy));
}

#[cfg(target_os = "dragonfly")]
#[tokio::test]
async fn a_name_the_system_does_not_give_a_device_of_the_kind_is_refused() {
    let refused = |name: &str| {
        let name = Name::parse(name).unwrap();
        Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tun).err().unwrap().to_string()
    };
    let why = "DragonFly BSD names its devices of this kind tun0, tun1 and so on";
    assert_eq!(["ipg0", "tap3", "tun"].map(refused), [why; 3]);
}

#[tokio::test]
#[ignore = "makes a TAP device in a network of its own; tools/interop.sh runs it"]
async fn a_tap_device_carries_its_hardware_address() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse(TAP).unwrap();
    let address = crate::ethernet::Address([0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00]);
    let _device = Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tap(address)).unwrap();
    assert_eq!(operator::hardware_address(TAP), "02:5c:ac:70:f8:00");
}

#[cfg(target_os = "illumos")]
#[tokio::test]
#[ignore = "makes a TAP device in a network of its own; tools/interop.sh runs it"]
async fn the_kernel_sends_arp_from_a_tap_devices_hardware_address() {
    if !testkit::netns::inside() {
        return;
    }
    let name = Name::parse(TAP).unwrap();
    let address = crate::ethernet::Address([0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00]);
    let device = Tun::open(&name, Mtu::new(256).unwrap(), Kind::Tap(address)).unwrap();
    operator::add_ethernet_address(TAP, "44.0.0.1/24");
    let sent = async {
        loop {
            let frame = device.read().await.unwrap();
            if frame[12..14] == [0x08, 0x06] {
                break frame;
            }
        }
    };
    let sent = tokio::time::timeout(std::time::Duration::from_secs(5), sent).await.unwrap();
    assert_eq!((&sent[6..12], &sent[22..28]), (&address.0[..], &address.0[..]));
}
