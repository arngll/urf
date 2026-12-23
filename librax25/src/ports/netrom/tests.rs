// SPDX-License-Identifier: ISC

use std::ffi::CString;

use proptest::prelude::*;

use super::Netrom;
use crate::ax25::Address;
use crate::ports::{Device, Entry, Interface, NotAPort, Refused, Table};

fn refused(line: &str) -> NotAPort {
    Entry::<Netrom>::parse(line.as_bytes()).unwrap_err()
}

fn nr0() -> Interface {
    let mut address = [0; 14];
    address[..7].copy_from_slice(&Address::parse(b"KZ2X-2").unwrap().0);
    Interface { name: c"nr0".to_owned(), kind: libc::ARPHRD_NETROM, address }
}

#[test]
fn a_line_is_a_name_a_callsign_an_alias_a_length_and_a_description() {
    let port = Entry::<Netrom>::parse(b"netrom kz2x-2 kznode 236 NET/ROM on VHF").unwrap();
    assert_eq!(port.name.as_c_str(), c"netrom");
    assert_eq!(port.address_text.as_c_str(), c"KZ2X-2");
    assert_eq!(port.settings.alias.as_c_str(), c"KZNODE");
    assert_eq!(port.settings.paclen, 236);
    assert_eq!(port.description.as_c_str(), c"NET/ROM on VHF");
}

#[test]
fn a_line_that_is_no_netrom_port_is_refused_with_the_reason() {
    assert_eq!(refused("netrom KZ2X-2 KZNODE 236"), NotAPort::TooFewFields);
    assert_eq!(refused("netrom KZ2X-2 KZNODE7 236 NET/ROM"), NotAPort::Alias);
    assert_eq!(refused("netrom KZ2X-2 KZNODE 0 NET/ROM"), NotAPort::Number("packet length"));
}

#[test]
fn a_netrom_port_without_its_interface_is_left_out_when_there_is_another() {
    let lines = b"netrom KZ2X-2 KZNODE 236 NET/ROM\nother KZ2X-8 OTHER 236 NET/ROM";
    let (table, refused) = Table::<Netrom>::read(lines, &[nr0()]);
    assert_eq!(refused, []);
    let [netrom] = table.ports() else { panic!("{table:?}") };
    assert_eq!(netrom.device, Device::Interface(c"nr0".to_owned()));

    let (table, _) = Table::<Netrom>::read(lines, &[]);
    let devices: Vec<_> = table.ports().iter().map(|port| port.device()).collect();
    assert_eq!(devices, [Some(c"netrom"), Some(c"other")]);
}

#[test]
fn a_netrom_port_with_the_alias_of_an_earlier_one_in_either_case_is_refused() {
    let lines = b"netrom KZ2X-2 KZNODE 236 first\nother KZ2X-8 kznode 236 the alias again";
    let (table, refused) = Table::<Netrom>::read(lines, &[]);
    assert_eq!(refused, [Refused { line: 2, why: NotAPort::RepeatedAlias }]);
    let names: Vec<_> = table.ports().iter().map(|port| port.entry.name.as_c_str()).collect();
    assert_eq!(names, [c"netrom"]);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_netrom_port_line_reads_back_as_written(
        name in "[!-~]{1,12}",
        callsign in "[A-Z0-9]{1,6}",
        ssid in 1..=15u8,
        alias in "[A-Z0-9#]{1,6}",
        paclen in 1..=i32::MAX,
        description in "[ -~\t]{1,40}",
    ) {
        let line = format!("{name} {callsign}-{ssid} {alias} {paclen} {description}");
        let entry = Entry::<Netrom>::parse(line.as_bytes()).unwrap();
        prop_assert_eq!(entry.name, CString::new(name).unwrap());
        prop_assert_eq!(entry.address_text, CString::new(format!("{callsign}-{ssid}")).unwrap());
        prop_assert_eq!(entry.settings.alias, CString::new(alias).unwrap());
        prop_assert_eq!(entry.settings.paclen, paclen);
        prop_assert_eq!(entry.description, CString::new(description).unwrap());
    }
}
