// SPDX-License-Identifier: ISC

//! Hamming(7,4) coding of IL2P's optional trailing CRC-16.
//!
//! The v0.6 specification (pages 11-12) sends the CRC as four codewords,
//! high nibble first, each a nibble in the low four bits under three parity
//! bits and a zero.  Its tables are reproduced here unchanged.

const ENCODE: [u8; 16] = [
    0x00, 0x71, 0x62, 0x13, 0x54, 0x25, 0x36, 0x47, 0x38, 0x49, 0x5a, 0x2b, 0x6c, 0x1d, 0x0e, 0x7f,
];

const DECODE: [u8; 128] = [
    0x0, 0x0, 0x0, 0x3, 0x0, 0x5, 0xe, 0x7, 0x0, 0x9, 0xe, 0xb, 0xe, 0xd, 0xe, 0xe, //
    0x0, 0x3, 0x3, 0x3, 0x4, 0xd, 0x6, 0x3, 0x8, 0xd, 0xa, 0x3, 0xd, 0xd, 0xe, 0xd, //
    0x0, 0x5, 0x2, 0xb, 0x5, 0x5, 0x6, 0x5, 0x8, 0xb, 0xb, 0xb, 0xc, 0x5, 0xe, 0xb, //
    0x8, 0x1, 0x6, 0x3, 0x6, 0x5, 0x6, 0x6, 0x8, 0x8, 0x8, 0xb, 0x8, 0xd, 0x6, 0xf, //
    0x0, 0x9, 0x2, 0x7, 0x4, 0x7, 0x7, 0x7, 0x9, 0x9, 0xa, 0x9, 0xc, 0x9, 0xe, 0x7, //
    0x4, 0x1, 0xa, 0x3, 0x4, 0x4, 0x4, 0x7, 0xa, 0x9, 0xa, 0xa, 0x4, 0xd, 0xa, 0xf, //
    0x2, 0x1, 0x2, 0x2, 0xc, 0x5, 0x2, 0x7, 0xc, 0x9, 0x2, 0xb, 0xc, 0xc, 0xc, 0xf, //
    0x1, 0x1, 0x2, 0x1, 0x4, 0x1, 0x6, 0xf, 0x8, 0x1, 0xa, 0xf, 0xc, 0xf, 0xf, 0xf, //
];

/// Bytes on the wire after an IL2P packet that carries its CRC.
pub(crate) const WIRE_BYTES: usize = 4;

pub(crate) fn encode(crc: u16) -> [u8; WIRE_BYTES] {
    std::array::from_fn(|index| ENCODE[usize::from((crc >> (12 - 4 * index)) & 15)])
}

pub(super) fn decode(wire: &[u8]) -> u16 {
    wire.iter().fold(0, |crc, byte| {
        (crc << 4) | u16::from(DECODE[usize::from(byte & 0x7f)])
    })
}

pub(super) fn distance(wire: &[u8], crc: u16) -> u32 {
    wire.iter()
        .zip(encode(crc))
        .map(|(byte, codeword)| ((byte ^ codeword) & 0x7f).count_ones())
        .sum()
}

pub(super) fn codeword_bits() -> impl Iterator<Item = usize> {
    (0..WIRE_BYTES * 8).filter(|position| position % 8 != 0)
}

pub(super) fn differing(wire: &[u8], crc: u16) -> impl Iterator<Item = usize> + '_ {
    let codewords = encode(crc);
    codeword_bits().filter(move |&position| {
        (wire[position / 8] ^ codewords[position / 8]) & (0x80 >> (position % 8)) != 0
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_crc_decodes_to_itself_through_one_flipped_bit_in_each_codeword(
            crc in any::<u16>(),
            flips in prop::collection::vec(prop::option::of(0..8u8), WIRE_BYTES),
        ) {
            let mut wire = encode(crc);
            for (byte, flip) in wire.iter_mut().zip(flips) {
                *byte ^= flip.map_or(0, |bit| 1 << bit);
            }
            prop_assert_eq!(decode(&wire), crc);
        }

        #[test]
        fn any_bytes_decode_to_a_crc(wire in prop::collection::vec(any::<u8>(), 0..=8)) {
            let low_nibbles = wire.len().min(4) * 4;
            let mask = u16::try_from((1u32 << low_nibbles) - 1).unwrap();
            prop_assert_eq!(decode(&wire) & !mask, 0);
        }
    }

    #[test]
    fn specification_examples() {
        assert_eq!(ENCODE[0x7], 0x47);
        assert_eq!(DECODE[0x06], 0xe);
    }

    #[test]
    fn crc_nibbles_are_sent_high_first() {
        assert_eq!(encode(0x7c44), [0x47, 0x6c, 0x54, 0x54]);
        assert_eq!(decode(&[0x47, 0x6c, 0x54, 0x54]), 0x7c44);
    }

    #[test]
    fn the_codeword_bits_are_all_but_the_zero_atop_each_byte() {
        assert_eq!(
            codeword_bits().collect::<Vec<_>>(),
            [
                1, 2, 3, 4, 5, 6, 7, 9, 10, 11, 12, 13, 14, 15, 17, 18, 19, 20, 21, 22, 23, 25, 26,
                27, 28, 29, 30, 31
            ]
        );
    }

    #[test]
    fn every_single_bit_error_is_corrected() {
        for nibble in 0..16u8 {
            for bit in 0..8 {
                let received = ENCODE[usize::from(nibble)] ^ (1 << bit);
                assert_eq!(
                    DECODE[usize::from(received & 0x7f)],
                    nibble,
                    "{nibble} {bit}"
                );
            }
        }
    }
}
