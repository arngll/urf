// SPDX-License-Identifier: ISC

use bytes::Bytes;
use twl2::bits::msb_first;
use twl2::hdlc::{HdlcDecoder, HdlcError};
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

fn bits(written: &str) -> Vec<bool> {
    written.chars().filter(|c| !c.is_whitespace()).map(|c| c == '1').collect()
}

fn sent() -> Vec<bool> {
    bits(FIGURE_3_4_SENT)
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

#[derive(Debug, PartialEq)]
enum Heard {
    Abort,
    Frame(Vec<u8>),
}

fn outcome(result: Result<Option<Bytes>, HdlcError>) -> Option<Heard> {
    match result {
        Ok(frame) => frame.map(|frame| Heard::Frame(frame.to_vec())),
        Err(HdlcError::Abort) => Some(Heard::Abort),
        Err(error) => panic!("{error}"),
    }
}

fn hear_hard(line: &[bool]) -> Vec<(usize, Heard)> {
    let mut decoder = HdlcDecoder::new();
    let mut buf = [0; 64];
    line.iter()
        .enumerate()
        .filter_map(|(index, &bit)| Some((index, outcome(decoder.push_bit(bit, &mut buf))?)))
        .collect()
}

fn hear_soft(line: &[bool]) -> Vec<(usize, Heard)> {
    let mut decoder = HdlcDecoder::new();
    let mut buf = [0; 64];
    let mut soft_buf = Vec::new();
    line.iter()
        .enumerate()
        .filter_map(|(index, &bit)| {
            let result = decoder.push_bit_soft(bit, 1.0, &mut buf, &mut soft_buf);
            Some((index, outcome(result)?))
        })
        .collect()
}

#[test]
fn six_ones_and_a_zero_directly_after_an_abort_are_a_flag() {
    let line = [bits("01111110 0100 1111111 111111 0"), sent()[8..].to_vec()].concat();
    let heard = [(18, Heard::Abort), (179, Heard::Frame(FIGURE_3_4.to_vec()))];
    assert_eq!(hear_hard(&line), heard);
    assert_eq!(hear_soft(&line), heard);
}

#[test]
fn seven_ones_and_a_zero_directly_after_an_abort_are_no_flag() {
    let line = [bits("01111110 0100 1111111 1111111 0"), sent()[8..].to_vec()].concat();
    assert_eq!(hear_hard(&line), [(18, Heard::Abort)]);
    assert_eq!(hear_soft(&line), [(18, Heard::Abort)]);
}

#[test]
fn a_frame_after_an_abort_and_a_whole_flag_is_received() {
    let line = [bits("01111110 0100 1111111 0"), sent()].concat();
    let heard = [(18, Heard::Abort), (181, Heard::Frame(FIGURE_3_4.to_vec()))];
    assert_eq!(hear_hard(&line), heard);
    assert_eq!(hear_soft(&line), heard);
}
