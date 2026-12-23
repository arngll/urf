// SPDX-License-Identifier: ISC

use bytes::Bytes;
use urf_protocol::ax25::{ControlField, Modulus, Pid, Poll, PollFinal, Seq, UnnumberedKind};

use super::*;
use crate::types;
use crate::types::ax25::Hop;
use crate::types::station::testing::id;

const BEACON_COMMANDED: [u8; 7] = [0x84, 0x8A, 0x82, 0x86, 0x9E, 0x9C, 0xE0];
const W1AW_5_COMMANDED: [u8; 7] = [0xAE, 0x62, 0x82, 0xAE, 0x40, 0x40, 0xEA];
const KZ2X_1_COMMANDING: [u8; 7] = [0x96, 0xB4, 0x64, 0xB0, 0x40, 0x40, 0x62];
const G4KLX_REPEATED: [u8; 7] = [0x8E, 0x68, 0x96, 0x98, 0xB0, 0x40, 0xE0];
const G4KLX_REPEATED_LAST: [u8; 7] = [0x8E, 0x68, 0x96, 0x98, 0xB0, 0x40, 0xE1];
const N0CALL_LAST: [u8; 7] = [0x9C, 0x60, 0x86, 0x82, 0x98, 0x98, 0x61];

#[test]
fn a_ui_frame_is_written_as_its_addresses_control_pid_and_information() {
    let given = types::ax25::Frame {
        src: id("KZ2X-1"),
        dst: id("BEACON"),
        via: vec![
            Hop { id: id("G4KLX"), repeated: true },
            Hop { id: id("N0CALL"), repeated: false },
        ],
        control: ControlField::U {
            kind: UnnumberedKind::Ui,
            poll_final: PollFinal::Poll(Poll::NoPoll),
        },
        pid: Some(Pid::NoLayer3),
        info: Bytes::from_static(b"hello"),
    };
    let octets = [
        &BEACON_COMMANDED[..],
        &KZ2X_1_COMMANDING,
        &G4KLX_REPEATED,
        &N0CALL_LAST,
        &[0x03, 0xF0],
        b"hello",
    ]
    .concat();
    assert_eq!(Frame::from(&given).encode(), octets);
}

#[test]
fn a_modulo_128_i_frame_is_read_with_its_hops_numbers_pid_and_information() {
    let octets = [
        &W1AW_5_COMMANDED[..],
        &KZ2X_1_COMMANDING,
        &G4KLX_REPEATED_LAST,
        &[0xC8, 0x4B, 0xCF],
        b"x",
    ]
    .concat();
    let read = Frame::parse_with_modulus(&octets, Modulus::Mod128).unwrap();
    assert_eq!(
        types::ax25::Frame::from(read),
        types::ax25::Frame {
            src: id("KZ2X-1"),
            dst: id("W1AW-5"),
            via: vec![Hop { id: id("G4KLX"), repeated: true }],
            control: ControlField::I {
                ns: Seq::new(100, Modulus::Mod128).unwrap(),
                nr: Seq::new(37, Modulus::Mod128).unwrap(),
                poll: Poll::Poll,
            },
            pid: Some(Pid::NetRom),
            info: Bytes::from_static(b"x"),
        }
    );
}
