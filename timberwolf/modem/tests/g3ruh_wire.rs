// SPDX-License-Identifier: MIT

use twmodem::g3ruh::{rrc_filter::RrcFilter, tx::G3ruh9600Tx};

#[test]
#[ignore]
fn zero_data_uses_nrzi_before_the_wire_scrambler() {
    let symbols = [0x55u8, 0x50, 0x2a, 0xff, 0xef, 0xd4, 0x5f, 0xfa];
    let mut shaping = RrcFilter::new(0.5, 9600.0, 48000.0, 63);
    let expected: Vec<f32> = symbols
        .iter()
        .flat_map(|byte| {
            (0..8)
                .rev()
                .map(move |bit| if byte & (1 << bit) != 0 { 1.0 } else { -1.0 })
        })
        .flat_map(|level| std::iter::repeat_n(level, 5))
        .map(|level| shaping.process(level))
        .collect();
    assert_eq!(
        G3ruh9600Tx::new(48000.0).encode_bits(&[false; 64]),
        expected
    );
}
