// SPDX-License-Identifier: ISC

//! Proofs that the table-driven CRC is CRC-16/X.25 as the standard
//! gives it bit by bit, and that a frame with its FCS checks good.

use super::X25;

/// CRC-16/X.25 one bit at a time: reflected polynomial 0x8408, all
/// ones in and out.
fn bitwise(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &byte in data {
        crc ^= u16::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0x8408
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Every frame up to sixteen bytes long.
#[kani::proof]
#[kani::unwind(17)]
fn the_fcs_is_crc16_x25() {
    let bytes: [u8; 16] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= bytes.len());
    let data = &bytes[..len];
    assert_eq!(X25.checksum(data), bitwise(data));
}

/// A frame followed by its FCS, low byte first, checks to the good
/// residue whatever the frame.
#[kani::proof]
#[kani::unwind(19)]
fn a_frame_with_its_fcs_checks_good() {
    let bytes: [u8; 16] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= bytes.len());
    let mut sealed = [0u8; 18];
    sealed[..len].copy_from_slice(&bytes[..len]);
    sealed[len..len + 2].copy_from_slice(&X25.checksum(&bytes[..len]).to_le_bytes());
    assert_eq!(X25.checksum(&sealed[..len + 2]), 0x0F47);
}
