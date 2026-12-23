// SPDX-License-Identifier: ISC

use std::ffi::{CStr, CString};

use libc::sa_family_t;
use proptest::collection::vec;
use proptest::prelude::*;

use super::ax25::Ax25;
use super::{Device, Entry, Interface, NotAPort, Port, Refused, Table};
use crate::ax25::Address;

const VHF: &[u8] = b"vhf KZ2X-1 1200 255 2 VHF, 144.390 MHz";

fn interface(name: &CStr, kind: sa_family_t, address: &str) -> Interface {
    let mut octets = [0; 14];
    octets[..7].copy_from_slice(&Address::parse(address.as_bytes()).unwrap().0);
    Interface { name: name.to_owned(), kind, address: octets }
}

fn ax0() -> Interface {
    interface(c"ax0", libc::ARPHRD_AX25, "KZ2X-1")
}

fn read(text: &str, interfaces: &[Interface]) -> Table<Ax25> {
    let (table, refused) = Table::read(text.as_bytes(), interfaces);
    assert_eq!(refused, []);
    table
}

fn refused(line: &str) -> NotAPort {
    Entry::<Ax25>::parse(line.as_bytes()).unwrap_err()
}

fn names(table: &Table<Ax25>) -> Vec<&CStr> {
    table.ports().iter().map(|port| port.entry.name.as_c_str()).collect()
}

fn name_of(port: Option<&Port<Ax25>>) -> Option<&CStr> {
    port.map(|port| port.entry.name.as_c_str())
}

#[test]
fn a_line_is_a_name_an_address_settings_and_a_description() {
    let vhf = Entry::<Ax25>::parse(VHF).unwrap();
    assert_eq!(vhf.name.as_c_str(), c"vhf");
    assert_eq!(vhf.address, Address::parse(b"KZ2X-1").unwrap());
    assert_eq!(vhf.address_text.as_c_str(), c"KZ2X-1");
    assert_eq!(vhf.settings.baud, 1200);
    assert_eq!(vhf.settings.paclen, 255);
    assert_eq!(vhf.settings.window, 2);
    assert_eq!(vhf.description.as_c_str(), c"VHF, 144.390 MHz");
}

#[test]
fn a_description_is_all_that_follows_one_blank() {
    let entry = Entry::<Ax25>::parse(b" vhf\tkz2x-07  1200 255 2   two  words ").unwrap();
    assert_eq!(entry.name.as_c_str(), c"vhf");
    assert_eq!(entry.address_text.as_c_str(), c"KZ2X-7");
    assert_eq!(entry.description.as_c_str(), c"  two  words ");
}

#[test]
fn a_number_is_the_digits_a_field_starts_with() {
    let entry = Entry::<Ax25>::parse(b"vhf KZ2X-1 fast +0255k 2.5 VHF").unwrap();
    assert_eq!(entry.settings.baud, 0);
    assert_eq!(entry.settings.paclen, 255);
    assert_eq!(entry.settings.window, 2);
}

#[test]
fn a_line_that_is_no_port_is_refused_with_the_reason() {
    assert_eq!(refused(" \t"), NotAPort::TooFewFields);
    assert_eq!(refused("vhf KZ2X-1 1200 255 2"), NotAPort::TooFewFields);
    assert_eq!(refused("vhf KZ2X-1 1200 255 2 "), NotAPort::TooFewFields);
    assert_eq!(refused("vhf KZ2X-1 -1 255 2 VHF"), NotAPort::Number("speed"));
    assert_eq!(refused("vhf KZ2X-1 99999999999 255 2 VHF"), NotAPort::Number("speed"));
    assert_eq!(refused("vhf KZ2X-1 1200 0 2 VHF"), NotAPort::Number("packet length"));
    assert_eq!(refused("vhf KZ2X-1 1200 255 x VHF"), NotAPort::Number("window"));
    assert_eq!(refused("vhf KZ2X-1 1200 255 2 V\0F"), NotAPort::NullOctet);
    for address in ["*", "KZ2X-16", "KZ2XABC", "KZ_X"] {
        let why = refused(&format!("vhf {address} 1200 255 2 VHF"));
        assert!(matches!(why, NotAPort::Address(_)), "{address}: {why:?}");
    }
}

#[test]
fn a_table_leaves_out_comments_and_empty_lines_and_counts_every_line() {
    let text = b"# a comment\n\nvhf KZ2X-1 1200 255 2 VHF\nbad\nhf KZ2X-5 300 128 1 HF";
    let (table, refused) = Table::<Ax25>::read(text, &[]);
    assert_eq!(names(&table), [c"vhf", c"hf"]);
    assert_eq!(refused, [Refused { line: 4, why: NotAPort::TooFewFields }]);
}

#[test]
fn a_port_that_repeats_a_name_or_an_address_is_refused() {
    let text = b"vhf KZ2X 1200 255 2 VHF\nVHF KZ2X-5 300 128 1 HF\nhf KZ2X-0 300 128 1 HF";
    let (table, refused) = Table::<Ax25>::read(text, &[]);
    assert_eq!(names(&table), [c"vhf"]);
    let expected = [
        Refused { line: 2, why: NotAPort::RepeatedName },
        Refused { line: 3, why: NotAPort::RepeatedAddress },
    ];
    assert_eq!(refused, expected);
}

#[test]
fn an_ax25_port_is_on_the_interface_with_its_address() {
    let nr0 = interface(c"nr0", libc::ARPHRD_NETROM, "KZ2X-5");
    let table = read("vhf KZ2X-1 1200 255 2 VHF\nhf KZ2X-5 300 128 1 HF", &[nr0.clone(), ax0()]);
    let [vhf, hf] = table.ports() else { panic!("{table:?}") };
    assert_eq!(vhf.device, Device::Interface(c"ax0".to_owned()));
    assert_eq!(vhf.device(), Some(c"ax0"));
    assert!(vhf.has_interface());
    assert_eq!(hf.device, Device::Missing);
    assert_eq!(hf.device(), None);
    assert_eq!(hf.configured_device(), c"hf");
    assert!(!hf.has_interface());

    let table = read("vhf KZ2X-1 1200 255 2 VHF", &[nr0]);
    assert_eq!(table.ports()[0].device, Device::NoInterfaces);
    assert_eq!(table.ports()[0].device(), Some(c"vhf"));
    assert!(!table.ports()[0].has_interface());
}

#[test]
fn a_port_is_found_by_its_name_in_any_case_its_device_or_its_address() {
    let table = read("vhf KZ2X-1 1200 255 2 VHF\nhf KZ2X-5 300 128 1 HF", &[ax0()]);
    assert_eq!(name_of(table.named(b"HF")), Some(c"hf"));
    assert_eq!(name_of(table.named(b"uhf")), None);
    assert_eq!(name_of(table.after(b"VHF")), Some(c"hf"));
    assert_eq!(name_of(table.after(b"hf")), None);
    assert_eq!(name_of(table.after(b"uhf")), None);
    assert_eq!(name_of(table.on_device(b"ax0")), Some(c"vhf"));
    assert_eq!(name_of(table.on_device(b"AX0")), None);
    assert_eq!(name_of(table.on_device(b"hf")), Some(c"hf"));
    assert_eq!(name_of(table.at_address(Address::parse(b"KZ2X-5").unwrap())), Some(c"hf"));
    assert_eq!(name_of(table.at_address(Address::parse(b"KZ2X").unwrap())), None);
}

#[test]
fn two_tables_are_equal_when_their_ports_and_devices_are() {
    let table = read("vhf KZ2X-1 1200 255 2 VHF", &[ax0()]);
    assert_eq!(table, read("# again\nvhf KZ2X-1 1200 255 2 VHF\n", &[ax0()]));
    assert_ne!(table, read("vhf KZ2X-1 1200 255 2 VHF", &[]));
    assert_ne!(table, read("vhf KZ2X-1 1200 255 3 VHF", &[ax0()]));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_port_line_reads_back_as_written(
        name in "[!-~]{1,12}",
        callsign in "[A-Z0-9]{1,6}",
        ssid in 1..=15u8,
        baud in 0..=i32::MAX,
        paclen in 1..=i32::MAX,
        window in 1..=i32::MAX,
        description in "[ -~\t]{1,40}",
    ) {
        let address = format!("{callsign}-{ssid}");
        let line = format!("{name} {address} {baud} {paclen} {window} {description}");
        let entry = Entry::<Ax25>::parse(line.as_bytes()).unwrap();
        prop_assert_eq!(entry.name, CString::new(name).unwrap());
        prop_assert_eq!(entry.address_text, CString::new(address).unwrap());
        prop_assert_eq!(entry.settings.baud, baud);
        prop_assert_eq!(entry.settings.paclen, paclen);
        prop_assert_eq!(entry.settings.window, window);
        prop_assert_eq!(entry.description, CString::new(description).unwrap());
    }

    #[test]
    fn a_file_of_ports_reads_back_as_written(ports in vec(("[a-z]{1,8}", 1..=15u8), 0..8)) {
        let lines: Vec<String> = ports
            .iter()
            .enumerate()
            .map(|(index, (name, ssid))| format!("{name}{index} KZ{index}X-{ssid} 1200 255 2 {name}"))
            .collect();
        let table = read(&lines.join("\n"), &[]);
        let written: Vec<String> = table
            .ports()
            .iter()
            .map(|port| {
                let Entry { name, address, settings, description, .. } = &port.entry;
                let (name, description) = (name.to_str().unwrap(), description.to_str().unwrap());
                let super::ax25::Settings { baud, paclen, window } = settings;
                format!("{name} {address} {baud} {paclen} {window} {description}")
            })
            .collect();
        prop_assert_eq!(written, lines);
    }

    #[test]
    fn any_line_is_refused_or_is_a_port(line in prop_oneof![
        vec(any::<u8>(), 0..64),
        "[ a\t]{0,3}[a-z]{0,3} KZ2X[-*0-9]{0,3} [-+0-9x]{0,12} [0-9]{0,3} [0-9]{0,3} ?[a-z\0]{0,3}"
            .prop_map(String::into_bytes),
    ]) {
        if let Ok(entry) = Entry::<Ax25>::parse(&line) {
            prop_assert!(entry.settings.baud >= 0);
            prop_assert!(entry.settings.paclen > 0 && entry.settings.window > 0);
        }
    }

    #[test]
    fn any_text_is_a_table_with_no_name_or_address_twice(text in prop_oneof![
        vec(any::<u8>(), 0..256),
        "([abA] KZ2X-[1-3] 1 1 1 x\n|#\n|x\n){0,8}".prop_map(String::into_bytes),
    ]) {
        let (table, _) = Table::<Ax25>::read(&text, &[ax0()]);
        for (index, port) in table.ports().iter().enumerate() {
            prop_assert_eq!(table.named(port.entry.name.to_bytes()), Some(&table.ports()[index]));
            prop_assert_eq!(table.at_address(port.entry.address), Some(&table.ports()[index]));
        }
    }
}
