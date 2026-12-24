// SPDX-License-Identifier: ISC

use bytes::Bytes;
use urf_protocol::ax25::Pid;

use super::{Carried, Qualified};

fn read(octets: &'static [u8]) -> Qualified {
    Qualified::parse(Bytes::from_static(octets))
}

#[test]
fn a_frame_is_carried_as_the_identifier_its_pid_and_its_data() {
    let frame = Carried { pid: Pid::NetRom, data: Bytes::from_static(b"nodes") };
    assert_eq!(&frame.encode()[..], b"\x7F\xCFnodes");
}

#[test]
fn the_identifier_and_a_pid_are_followed_by_the_frames_data() {
    let carried = Carried { pid: Pid::ArpaInternet, data: Bytes::from_static(b"\x7Fip") };
    assert_eq!(read(b"\x7F\xCC\x7Fip"), Qualified::Carried(carried));
}

#[test]
fn a_pid_with_nothing_after_it_is_a_frame_with_no_data() {
    let carried = Carried { pid: Pid::Other(0x42), data: Bytes::new() };
    assert_eq!(read(b"\x7F\x42"), Qualified::Carried(carried));
}

#[test]
fn data_with_another_first_octet_carries_no_pid() {
    assert_eq!(read(b"\x01\xCFnodes"), Qualified::Other(Bytes::from_static(b"\x01\xCFnodes")));
}

#[test]
fn the_identifier_alone_carries_no_pid() {
    assert_eq!(read(b"\x7F"), Qualified::Other(Bytes::from_static(b"\x7F")));
}

#[test]
fn no_data_carries_no_pid() {
    assert_eq!(read(b""), Qualified::Other(Bytes::new()));
}
