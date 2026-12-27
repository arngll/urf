// SPDX-License-Identifier: ISC

use std::ffi::CString;

use proptest::prelude::*;

use super::Rose;
use crate::ports::{Device, Entry, Interface, NotAPort, Refused, Table};
use crate::rose::Address;

fn rose0() -> Interface {
    let address = [0x31, 0x00, 0x12, 0x34, 0x56, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    Interface { name: c"rose0".to_owned(), kind: libc::ARPHRD_ROSE, address }
}

#[test]
fn a_line_is_a_name_an_address_and_a_description() {
    let port = Entry::<Rose>::parse(b"rose 3100123456 ROSE on VHF").unwrap();
    assert_eq!(port.name.as_c_str(), c"rose");
    assert_eq!(port.address, Address([0x31, 0x00, 0x12, 0x34, 0x56]));
    assert_eq!(port.address_text.as_c_str(), c"3100123456");
    assert_eq!(port.description.as_c_str(), c"ROSE on VHF");
}

#[test]
fn a_port_whose_address_is_written_with_a_hyphen_has_the_address_without_it() {
    let port = Entry::<Rose>::parse(b"rose 3100-123456 ROSE on VHF").unwrap();
    assert_eq!(port.address_text.as_c_str(), c"3100123456");
}

#[test]
fn a_line_that_is_no_rose_port_is_refused_with_the_reason() {
    let text = b"rose 3100123456\nshort 310012345 ROSE\nletters 31001234AB ROSE";
    let (table, refused) = Table::<Rose>::read(text, &[]);
    assert!(table.ports().is_empty());
    let not_an_address = |digits: &str| {
        let why =
            format!("\"{digits}\" is not a ROSE address: a ROSE address is 10 decimal digits");
        NotAPort::Address(why)
    };
    let expected = [
        Refused { line: 1, why: NotAPort::TooFewFields },
        Refused { line: 2, why: not_an_address("310012345") },
        Refused { line: 3, why: not_an_address("31001234AB") },
    ];
    assert_eq!(refused, expected);
}

#[test]
fn a_rose_port_without_its_interface_is_left_out_when_there_is_another() {
    let lines = b"rose 3100123456 ROSE\nother 3100999999 ROSE";
    let (table, refused) = Table::<Rose>::read(lines, &[rose0()]);
    assert_eq!(refused, []);
    let [rose] = table.ports() else { panic!("{table:?}") };
    assert_eq!(rose.device, Device::Interface(c"rose0".to_owned()));

    let (table, _) = Table::<Rose>::read(lines, &[]);
    let devices: Vec<_> = table.ports().iter().map(|port| port.device()).collect();
    assert_eq!(devices, [Some(c"rose"), Some(c"other")]);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_rose_port_line_reads_back_as_written(
        name in "[!-~]{1,12}",
        address in "[0-9]{10}",
        description in "[ -~\t]{1,40}",
    ) {
        let line = format!("{name} {address} {description}");
        let entry = Entry::<Rose>::parse(line.as_bytes()).unwrap();
        prop_assert_eq!(entry.name, CString::new(name).unwrap());
        prop_assert_eq!(entry.address_text, CString::new(address).unwrap());
        prop_assert_eq!(entry.description, CString::new(description).unwrap());
    }
}
