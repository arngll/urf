// SPDX-License-Identifier: ISC

use rustix::io::Errno;
use urf::types::station::testing::id;
use urf::types::{port, rose};
use urf::wire::station::Identity;
use urf::wire::{self, netrom};

use super::*;
use crate::config::{Address, Addressing, Config};
use crate::linux::{Ifreq, Ioctl, State};
use crate::socket::Privilege;
use crate::testing::interfaces;

fn names(found: Option<&Interface>) -> Option<(&str, u32)> {
    found.map(|interface| (interface.name.as_str(), interface.index.get()))
}

#[test]
fn an_interfaces_index_counts_from_0x41580000_in_the_order_configured() {
    let interfaces = interfaces();
    let indexes: Vec<(&str, u32)> = interfaces
        .iter()
        .map(|interface| (interface.name.as_str(), interface.index.get()))
        .collect();
    assert_eq!(
        indexes,
        [("ax0", 0x4158_0000), ("nr0", 0x4158_0001), ("rose0", 0x4158_0002), ("ax1", 0x4158_0003)]
    );
}

#[test]
fn an_ax25_interface_is_found_by_its_port() {
    let interfaces = interfaces();
    assert_eq!(
        names(interfaces.by_port(&port::Name::parse("vhf").unwrap())),
        Some(("ax0", 0x4158_0000))
    );
    assert_eq!(
        names(interfaces.by_port(&port::Name::parse("hf").unwrap())),
        Some(("ax1", 0x4158_0003))
    );
    assert_eq!(names(interfaces.by_port(&port::Name::parse("uhf").unwrap())), None);
}

#[test]
fn an_interface_is_found_by_its_name() {
    let interfaces = interfaces();
    assert_eq!(names(interfaces.by_name("rose0")), Some(("rose0", 0x4158_0002)));
    assert_eq!(
        interfaces.by_name("ax0").map(|interface| &interface.addressing),
        Some(&Addressing::Ax25 { port: port::Name::parse("vhf").unwrap(), id: id("KZ2X-1") })
    );
    assert_eq!(names(interfaces.by_name("ax2")), None);
    assert_eq!(names(interfaces.by_name("AX0")), None);
}

#[test]
fn an_interface_is_found_by_its_index() {
    let interfaces = interfaces();
    assert_eq!(names(interfaces.by_index(0x4158_0000)), Some(("ax0", 0x4158_0000)));
    assert_eq!(names(interfaces.by_index(0x4158_0003)), Some(("ax1", 0x4158_0003)));
    assert_eq!(names(interfaces.by_index(0x4158_0004)), None);
    assert_eq!(names(interfaces.by_index(0x4157_ffff)), None);
    assert_eq!(names(interfaces.by_index(0)), None);
    assert_eq!(names(interfaces.by_index(1)), None);
}

#[test]
fn an_interface_is_found_by_its_address_within_its_family() {
    let interfaces = interfaces();
    assert_eq!(
        names(interfaces.by_address(Address::Ax25(id("KZ2X-1")))),
        Some(("ax0", 0x4158_0000))
    );
    assert_eq!(
        names(interfaces.by_address(Address::Ax25(id("KZ2X-2")))),
        Some(("ax1", 0x4158_0003))
    );
    assert_eq!(
        names(interfaces.by_address(Address::Netrom(id("KZ2X-2")))),
        Some(("nr0", 0x4158_0001))
    );
    assert_eq!(names(interfaces.by_address(Address::Netrom(id("KZ2X-1")))), None);
    let rose0 = rose::Address::parse_str("3100123456").unwrap();
    assert_eq!(names(interfaces.by_address(Address::Rose(rose0))), Some(("rose0", 0x4158_0002)));
    let elsewhere = rose::Address::parse_str("3100654321").unwrap();
    assert_eq!(names(interfaces.by_address(Address::Rose(elsewhere))), None);
}

#[test]
fn an_interface_reads_as_its_name_its_index_and_its_link() {
    let lines: Vec<String> = interfaces().iter().map(Interface::to_string).collect();
    assert_eq!(
        lines,
        [
            "ax0 0x41580000: ax25 KZ2X-1 on vhf",
            "nr0 0x41580001: netrom KZ2X-2 alias KZNODE",
            "rose0 0x41580002: rose 3100123456",
            "ax1 0x41580003: ax25 KZ2X-2 on hf",
        ]
    );
}

#[test]
fn no_interfaces_configured_finds_nothing() {
    let interfaces = Interfaces::new(Vec::new());
    assert_eq!(interfaces.iter().count(), 0);
    assert_eq!(names(interfaces.by_name("ax0")), None);
    assert_eq!(names(interfaces.by_index(0x4158_0000)), None);
}

fn named(name: &[u8]) -> Ifreq {
    let mut bytes = [0; 40];
    bytes[..name.len()].copy_from_slice(name);
    Ifreq::read(&bytes).unwrap()
}

fn indexed(index: u32) -> Ifreq {
    let mut bytes = [0; 40];
    bytes[16..20].copy_from_slice(&index.to_le_bytes());
    Ifreq::read(&bytes).unwrap()
}

#[test]
fn an_interface_request_other_than_siocgifname_asks_for_the_interface_it_names() {
    let interfaces = interfaces();
    for ioctl in [Ioctl::HardwareAddress, Ioctl::Flags, Ioctl::Index, Ioctl::Mtu] {
        assert_eq!(names(interfaces.for_ioctl(ioctl, &named(b"nr0"))), Some(("nr0", 0x4158_0001)));
        assert_eq!(
            names(interfaces.for_ioctl(ioctl, &named(b"ax1:3"))),
            Some(("ax1", 0x4158_0003))
        );
        assert_eq!(names(interfaces.for_ioctl(ioctl, &named(b"eth0"))), None);
        assert_eq!(names(interfaces.for_ioctl(ioctl, &indexed(0x4158_0001))), None);
    }
}

#[test]
fn siocgifname_asks_for_the_interface_at_the_index_it_carries() {
    let interfaces = interfaces();
    let asked = |ifreq| names(interfaces.for_ioctl(Ioctl::Name, &ifreq));
    assert_eq!(asked(indexed(0x4158_0002)), Some(("rose0", 0x4158_0002)));
    assert_eq!(asked(indexed(0x4158_0004)), None);
    assert_eq!(asked(named(b"ax0")), None);
}

#[test]
fn an_interface_is_down_while_packetd_is_out_of_reach() {
    let interfaces = interfaces();
    for interface in interfaces.iter() {
        assert_eq!(interface.state(&Ports::OutOfReach), State::Down, "{interface}");
    }
}

#[test]
fn an_ax25_interface_is_up_while_packetd_lists_its_port() {
    let interfaces = interfaces();
    let listed = Ports::Listed(vec![port::Name::parse("vhf").unwrap(), port::Name::local()]);
    let states: Vec<(&str, State)> = interfaces
        .iter()
        .map(|interface| (interface.name.as_str(), interface.state(&listed)))
        .collect();
    assert_eq!(
        states,
        [("ax0", State::Up), ("nr0", State::Up), ("rose0", State::Up), ("ax1", State::Down)]
    );
}

#[test]
fn netrom_and_rose_interfaces_are_up_while_packetd_is_in_reach_whatever_ports_it_lists() {
    let interfaces = interfaces();
    let none = Ports::Listed(Vec::new());
    let states: Vec<(&str, State)> = interfaces
        .iter()
        .map(|interface| (interface.name.as_str(), interface.state(&none)))
        .collect();
    assert_eq!(
        states,
        [("ax0", State::Down), ("nr0", State::Up), ("rose0", State::Up), ("ax1", State::Down)]
    );
}

fn mtu_of(name: &[u8], mtu: i32) -> Ifreq {
    let mut bytes = [0; 40];
    bytes[..name.len()].copy_from_slice(name);
    bytes[16..20].copy_from_slice(&mtu.to_ne_bytes());
    Ifreq::read(&bytes).unwrap()
}

#[test]
fn each_kind_of_interface_starts_with_the_mtu_the_kernel_gave_its_device() {
    let interfaces = interfaces();
    let started: Vec<(&str, u32)> =
        interfaces.iter().map(|interface| (interface.name.as_str(), interface.mtu)).collect();
    assert_eq!(started, [("ax0", 256), ("nr0", 236), ("rose0", 249), ("ax1", 256)]);
}

#[test]
fn an_interface_keeps_the_mtu_it_was_last_given_and_the_others_keep_theirs() {
    let mut interfaces = interfaces();
    let rose0 = interfaces.by_name("rose0").unwrap().index;
    interfaces.set_mtu(rose0, 128);
    interfaces.set_mtu(rose0, 251);
    let kept: Vec<(&str, u32)> =
        interfaces.iter().map(|interface| (interface.name.as_str(), interface.mtu)).collect();
    assert_eq!(kept, [("ax0", 256), ("nr0", 236), ("rose0", 251), ("ax1", 256)]);
}

#[test]
fn an_mtu_given_by_a_privileged_caller_is_taken_unless_it_is_negative() {
    assert_eq!(requested_mtu(&mtu_of(b"rose0", 251), Privilege::Privileged), Ok(251));
    assert_eq!(requested_mtu(&mtu_of(b"rose0", 0), Privilege::Privileged), Ok(0));
    assert_eq!(requested_mtu(&mtu_of(b"nr0", -1), Privilege::Privileged), Err(Errno::INVAL));
    assert_eq!(requested_mtu(&mtu_of(b"nr0", i32::MIN), Privilege::Privileged), Err(Errno::INVAL));
}

#[test]
fn an_mtu_given_by_an_unprivileged_caller_is_eperm_whatever_it_is() {
    assert_eq!(requested_mtu(&mtu_of(b"rose0", 251), Privilege::Unprivileged), Err(Errno::PERM));
    assert_eq!(requested_mtu(&mtu_of(b"rose0", -1), Privilege::Unprivileged), Err(Errno::PERM));
}

#[test]
fn an_interface_named_as_one_of_the_kernels_is_shadowed() {
    let config = Config::parse(
        r#"daemon { address unix "/run/packetd/sessions.sock"; }
interface "nr0" { netrom { id "KZ2X-2"; alias "KZNODE"; }; }
interface "lo" { netrom { id "KZ2X-3"; alias "KZLO"; }; }
"#,
    )
    .unwrap();
    let interfaces = Interfaces::new(config.interfaces);
    assert_eq!(names(interfaces.shadowed().unwrap()), Some(("lo", 0x4158_0001)));
}

fn netrom_node(address: &str, own_addresses: &[&str]) -> netrom::Node {
    netrom::Node {
        address: id(address),
        alias: None,
        own_addresses: own_addresses.iter().map(|&address| id(address)).collect(),
    }
}

fn rose_node(address: &str, coverage: &[&str]) -> wire::rose::Node {
    wire::rose::Node {
        ax25: id("KZ2X"),
        address: rose::Address::parse_str(address).unwrap(),
        coverage: coverage.iter().map(|&to| rose::Address::parse_str(to).unwrap()).collect(),
        far_ends: Default::default(),
    }
}

fn station(netrom: Option<netrom::Node>, rose: Option<wire::rose::Node>) -> Identity {
    Identity { netrom, rose, arngll: None, ports: Vec::new() }
}

fn elsewhere(station: &Identity) -> Option<String> {
    interfaces().elsewhere(station).map(|elsewhere| elsewhere.to_string())
}

const NR0_ELSEWHERE: &str = "interface nr0 has the NET/ROM address KZ2X-2, which is not one of the \
    station's; add `own_address \"KZ2X-2\"` to the `netrom` block of the station's configuration";

const ROSE0_ELSEWHERE: &str = "interface rose0 has the ROSE address 3100123456, which is not one \
    of the station's; add `address \"3100123456\"` to the `rose` block of the station's \
    configuration";

#[test]
fn a_netrom_interface_is_at_the_nodes_address_or_one_of_its_further_ones() {
    let rose = Some(rose_node("3100123456", &[]));
    assert_eq!(elsewhere(&station(Some(netrom_node("KZ2X-2", &[])), rose.clone())), None);
    let further = netrom_node("KZ2X", &["KZ2X-5", "KZ2X-2"]);
    assert_eq!(elsewhere(&station(Some(further), rose)), None);
}

#[test]
fn a_netrom_interface_at_any_other_address_is_named_with_the_line_to_add() {
    let rose = Some(rose_node("3100123456", &[]));
    let without = station(None, rose.clone());
    assert_eq!(elsewhere(&without).as_deref(), Some(NR0_ELSEWHERE));
    let others = station(Some(netrom_node("KZ2X", &["KZ2X-1", "KZ2X-3"])), rose);
    assert_eq!(elsewhere(&others).as_deref(), Some(NR0_ELSEWHERE));
}

#[test]
fn a_rose_interface_is_at_the_nodes_address_or_one_it_covers() {
    let netrom = Some(netrom_node("KZ2X-2", &[]));
    let covered = rose_node("3100123400", &["3100123455", "3100123456"]);
    assert_eq!(elsewhere(&station(netrom, Some(covered))), None);
}

#[test]
fn a_rose_interface_at_any_other_address_is_named_with_the_line_to_add() {
    let netrom = Some(netrom_node("KZ2X-2", &[]));
    let without = station(netrom.clone(), None);
    assert_eq!(elsewhere(&without).as_deref(), Some(ROSE0_ELSEWHERE));
    let others = station(netrom, Some(rose_node("3100123400", &["3100123455"])));
    assert_eq!(elsewhere(&others).as_deref(), Some(ROSE0_ELSEWHERE));
}

#[test]
fn ax25_interfaces_need_no_address_of_the_stations() {
    let config = Config::parse(
        r#"daemon { address unix "/run/packetd/sessions.sock"; }
interface "ax0" { ax25 { port "vhf"; id "KZ2X-1"; }; }
"#,
    )
    .unwrap();
    let ax25_only = Interfaces::new(config.interfaces);
    assert!(!ax25_only.need_the_stations_addresses());
    assert_eq!(ax25_only.elsewhere(&station(None, None)), None);
    assert!(interfaces().need_the_stations_addresses());
}

#[test]
fn interfaces_the_kernel_has_none_of_are_not_shadowed() {
    assert_eq!(names(interfaces().shadowed().unwrap()), None);
}
