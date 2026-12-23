// SPDX-License-Identifier: ISC

use std::ffi::CStr;

use libc::c_char;

use super::{Ax25, Backend, PortInfo};
use crate::ax25::Address;
use crate::ports::{Interface, Table};

fn text(field: &[c_char]) -> String {
    let octets: Vec<u8> = field.iter().map(|&octet| octet as u8).collect();
    CStr::from_bytes_until_nul(&octets).unwrap().to_str().unwrap().to_owned()
}

#[test]
fn a_ports_information_has_its_settings_and_is_the_kernels_when_it_has_an_interface() {
    let mut address = [0; 14];
    address[..7].copy_from_slice(&Address::parse(b"KZ2X-1").unwrap().0);
    let ax0 = Interface { name: c"ax0".to_owned(), kind: libc::ARPHRD_AX25, address };
    let lines = b"vhf KZ2X-1 1200 255 2 VHF\nhf KZ2X-5 300 128 1 HF";
    let (table, _) = Table::<Ax25>::read(lines, &[ax0]);

    let vhf = PortInfo::of(table.named(b"vhf"));
    assert_eq!((vhf.backend, vhf.port, vhf.channel), (Backend::Ax25PortKernel, -1, -1));
    assert_eq!((vhf.baud, vhf.window, vhf.paclen), (1200, 2, 255));
    assert_eq!(text(&vhf.call), "KZ2X-1");
    assert_eq!(text(&vhf.dev), "ax0");
    assert_eq!(text(&vhf.desc), "VHF");
    assert_eq!(text(&vhf.upstream), "");
    assert_eq!(text(&vhf.node), "");

    let hf = PortInfo::of(table.named(b"hf"));
    assert_eq!(hf.backend, Backend::Ax25PortNone);
    assert_eq!(text(&hf.dev), "hf");
}

#[test]
fn a_text_too_long_for_its_field_is_cut_and_still_ends() {
    let line = format!("{} KZ2X-1 1200 255 2 {}", "n".repeat(70), "d".repeat(90));
    let (table, _) = Table::<Ax25>::read(line.as_bytes(), &[]);
    let info = PortInfo::of(table.ports().first());
    assert_eq!(text(&info.dev), "n".repeat(63));
    assert_eq!(text(&info.desc), "d".repeat(79));
}
