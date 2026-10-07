// SPDX-License-Identifier: ISC

//! Proof that the bit writer packs bits most significant first, pads the
//! last byte with zeros, and refuses, without panicking, a buffer too
//! small for them.

use super::BitWriter;
use crate::hdlc::HdlcError;

/// Every run of up to sixteen bits, into a buffer of none to two bytes.
#[kani::proof]
#[kani::unwind(17)]
fn bits_pack_most_significant_first_into_a_buffer_that_holds_them() {
    let bits: [bool; 16] = kani::any();
    let count: usize = kani::any();
    let room: usize = kani::any();
    kani::assume(count <= bits.len() && room <= 2);

    let mut buf = [0u8; 2];
    let mut writer = BitWriter::new(&mut buf[..room]);
    let written = bits[..count]
        .iter()
        .try_for_each(|&bit| writer.write_bit(bit))
        .and_then(|()| writer.flush());

    let needed = count.div_ceil(8);
    if needed <= room {
        assert_eq!(written.unwrap(), needed);
        for (index, &bit) in bits[..count].iter().enumerate() {
            assert_eq!(buf[index / 8] << (index % 8) & 0x80 != 0, bit);
        }
        for index in count..needed * 8 {
            assert_eq!(buf[index / 8] << (index % 8) & 0x80, 0);
        }
    } else {
        assert!(matches!(
            written,
            Err(HdlcError::EncodeBufTooSmall { needed, available })
                if needed == room + 1 && available == room
        ));
    }
}
