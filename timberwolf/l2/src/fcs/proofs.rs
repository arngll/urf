// SPDX-License-Identifier: ISC

//! Proofs that the byte-wise CRCs are the polynomial x^16 + x^12 + x^5 + 1
//! shifted in one bit at a time as the standards define them, and that the
//! HDLC residue check accepts exactly the frames that end in their FCS.

use super::{check_hdlc_fcs, crc16_ccitt_false, crc16_hdlc};

/// The generator x^16 + x^12 + x^5 + 1, its x^16 term implied.
const POLYNOMIAL: u16 = 0x1021;

/// A shift register dividing by [`POLYNOMIAL`], fed each byte's bits in
/// the order `bits` gives, starting from all ones.
fn shift_register(data: &[u8], bits: impl Fn(u8) -> [bool; 8]) -> u16 {
    let mut register: u16 = 0xFFFF;
    for &byte in data {
        for bit in bits(byte) {
            let feedback = (register & 0x8000 != 0) != bit;
            register <<= 1;
            if feedback {
                register ^= POLYNOMIAL;
            }
        }
    }
    register
}

fn least_significant_first(byte: u8) -> [bool; 8] {
    std::array::from_fn(|bit| byte >> bit & 1 == 1)
}

fn most_significant_first(byte: u8) -> [bool; 8] {
    std::array::from_fn(|bit| byte << bit & 0x80 != 0)
}

/// Every frame up to sixteen bytes long.
fn frame() -> ([u8; 16], usize) {
    let bytes: [u8; 16] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= bytes.len());
    (bytes, len)
}

/// HDLC sends each byte least significant bit first, and the FCS is the
/// register's complement sent the same way, so bit-reversed.
#[kani::proof]
#[kani::unwind(17)]
fn the_hdlc_fcs_is_the_complemented_register_fed_least_significant_bit_first() {
    let (bytes, len) = frame();
    let data = &bytes[..len];
    assert_eq!(
        crc16_hdlc(data),
        !shift_register(data, least_significant_first).reverse_bits()
    );
}

/// CRC-16/CCITT-FALSE is the register itself, fed most significant bit
/// first.
#[kani::proof]
#[kani::unwind(17)]
fn the_ccitt_false_crc_is_the_register_fed_most_significant_bit_first() {
    let (bytes, len) = frame();
    let data = &bytes[..len];
    assert_eq!(
        crc16_ccitt_false(data),
        shift_register(data, most_significant_first)
    );
}

/// The residue check holds exactly when the last two bytes are the FCS of
/// those before them, low byte first, for every input up to eighteen bytes:
/// a sixteen-byte frame and its FCS.
#[kani::proof]
#[kani::unwind(19)]
fn a_frame_checks_good_exactly_when_it_ends_in_its_fcs() {
    let bytes: [u8; 18] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= bytes.len());
    let data = &bytes[..len];
    let ends_in_fcs = len >= 2 && {
        let (frame, fcs) = data.split_at(len - 2);
        crc16_hdlc(frame).to_le_bytes() == fcs
    };
    assert_eq!(check_hdlc_fcs(data), ends_in_fcs);
}
