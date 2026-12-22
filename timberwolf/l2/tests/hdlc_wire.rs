// SPDX-License-Identifier: ISC

use twl2::bits::msb_first;
use twl2::hdlc::HdlcDecoder;
use twl2::hdlc_encode::{hdlc_encode, hdlc_encode_bits};

const FIGURE_3_4: [u8; 16] = [
    0x98, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, 0x98, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, 0x3E, 0xF0,
];

const FIGURE_3_4_SENT: &str = "01111110 \
     00011001 00101001 01110110 00000101 00000010 00000010 00000111 \
     00011001 01110110 00011001 01010001 01011001 00000010 10000110 \
     011111000 00001111 \
     01110111 000111110 \
     01111110";

fn sent() -> Vec<bool> {
    FIGURE_3_4_SENT.chars().filter(|c| !c.is_whitespace()).map(|c| c == '1').collect()
}

#[test]
fn the_bits_of_figure_3_4_decode_to_its_octets_as_the_closing_flag_ends() {
    let mut hard = HdlcDecoder::new();
    let mut soft = HdlcDecoder::new();
    let mut buf = [0; 64];
    let mut soft_buf = Vec::new();
    let mut frames = Vec::new();
    for (index, bit) in sent().into_iter().enumerate() {
        if let Some(frame) = hard.push_bit(bit, &mut buf).unwrap() {
            frames.push(("hard", index, frame.to_vec()));
        }
        if let Some(frame) = soft.push_bit_soft(bit, 1.0, &mut buf, &mut soft_buf).unwrap() {
            frames.push(("soft", index, frame.to_vec()));
        }
    }
    assert_eq!(frames, [("hard", 161, FIGURE_3_4.to_vec()), ("soft", 161, FIGURE_3_4.to_vec())]);
}

#[test]
fn the_octets_of_figure_3_4_encode_to_its_bits_and_six_zeros_of_padding() {
    let mut buf = [0xFF; 64];
    assert_eq!(hdlc_encode_bits(&FIGURE_3_4, &mut buf).unwrap(), 162);
    let mut expected = sent();
    expected.extend([false; 6]);
    assert_eq!(msb_first(&buf[..21]).collect::<Vec<bool>>(), expected);
    assert_eq!(buf[21..], [0xFF; 43]);
    assert_eq!(hdlc_encode(&FIGURE_3_4, &mut buf).unwrap(), 21);
}
