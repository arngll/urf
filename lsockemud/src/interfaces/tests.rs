// SPDX-License-Identifier: ISC

use urf::types::station::testing::id;
use urf::types::{port, rose};

use super::*;
use crate::config::{Address, Config, Link};

const CONFIG: &str = r#"daemon {
    address unix "/run/packetd/sessions.sock"
}
interface "ax0" {
    ax25 {
        port "vhf"
        id "KZ2X-1"
    }
}
interface "nr0" {
    netrom {
        id "KZ2X-2"
        alias "KZNODE"
    }
}
interface "rose0" {
    rose {
        address "3100123456"
    }
}
interface "ax1" {
    ax25 {
        port "hf"
        id "KZ2X-2"
    }
}
"#;

fn interfaces() -> Interfaces {
    Interfaces::new(Config::parse(CONFIG).unwrap().interfaces)
}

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
fn an_interface_is_found_by_its_name() {
    let interfaces = interfaces();
    assert_eq!(names(interfaces.by_name("rose0")), Some(("rose0", 0x4158_0002)));
    assert_eq!(
        interfaces.by_name("ax0").map(|interface| &interface.link),
        Some(&Link::Ax25 { port: port::Name::parse("vhf").unwrap(), id: id("KZ2X-1") })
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
