// SPDX-License-Identifier: ISC

//! Proofs, for every control byte, that the control field decodes
//! without panicking and encodes back to what it came from.

use super::{CommandResponse, ControlBytes, ControlField};

fn any_cr() -> CommandResponse {
    match kani::any::<u8>() % 3 {
        0 => CommandResponse::Command,
        1 => CommandResponse::Response,
        _ => CommandResponse::OldVersion,
    }
}

/// At modulo 8 every bit of the byte means something, so a byte that
/// decodes encodes back to itself.
#[kani::proof]
fn a_mod8_control_byte_that_decodes_encodes_back_to_itself() {
    let byte: u8 = kani::any();
    if let Ok(control) = ControlField::decode_mod8(byte, any_cr()) {
        assert_eq!(control.encode(), ControlBytes::One(byte));
    }
}

/// At modulo 128 the first byte of an I or S frame has bits nothing
/// reads, so what decodes is what its encoding decodes to.
#[kani::proof]
fn a_mod128_control_field_that_decodes_encodes_back_to_itself() {
    let bytes: [u8; 2] = kani::any();
    let cr = any_cr();
    if let Ok(control) = ControlField::decode_mod128(bytes, cr) {
        let again = match control.encode() {
            ControlBytes::One(byte) => ControlField::decode_mod8(byte, cr),
            ControlBytes::Two(bytes) => ControlField::decode_mod128(bytes, cr),
        };
        assert_eq!(again, Ok(control));
    }
}
