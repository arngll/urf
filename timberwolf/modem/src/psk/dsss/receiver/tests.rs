// SPDX-License-Identifier: ISC

use super::*;

fn chips(words: &[u32]) -> Vec<f32> {
    words
        .iter()
        .flat_map(|&word| {
            (0..32).rev().map(move |bit| if word & (1 << bit) == 0 { -1.0 } else { 1.0 })
        })
        .collect()
}

fn packet() -> Vec<f32> {
    chips(&[
        0xd9c3522e, 0xd9c3522e, 0xd9c3522e, 0xd9c3522e, 0x9c3522ed, 0x7b8c9607, 0x22ed9c35,
        0xd9c3522e, 0xed9c3522, 0xd9c3522e,
    ])
}

fn short_packet() -> Vec<f32> {
    chips(&[
        0xd9c3522e, 0xd9c3522e, 0x9c3522ed, 0x7b8c9607, 0x22ed9c35, 0xd9c3522e, 0xed9c3522,
        0xd9c3522e,
    ])
}

#[test]
fn every_chip_phase_emits_the_exact_bytes_after_the_delimiter() {
    for offset in 0..32 {
        let mut receiver = Receiver::default();
        let events: Vec<Event> = std::iter::repeat_n(0.0, offset)
            .chain(packet())
            .filter_map(|chip| receiver.push(chip))
            .collect();
        assert_eq!(events, [Event::Start, Event::Byte(3), Event::Byte(1)], "offset={offset}");
    }
}

#[test]
fn reset_acquires_a_new_chip_phase() {
    let mut receiver = Receiver::default();
    for offset in [7, 23] {
        receiver.reset();
        let events: Vec<Event> = std::iter::repeat_n(0.0, offset)
            .chain(packet())
            .filter_map(|chip| receiver.push(chip))
            .collect();
        assert_eq!(events, [Event::Start, Event::Byte(3), Event::Byte(1)]);
    }
}

#[test]
fn silence_and_preamble_without_delimiter_emit_nothing() {
    let mut receiver = Receiver::default();
    let events: Vec<Event> = std::iter::repeat_n(0.0, 128)
        .chain(packet().into_iter().take(64))
        .filter_map(|chip| receiver.push(chip))
        .collect();
    assert_eq!(events, []);
}

#[test]
fn a_delimiter_after_fewer_than_four_preamble_symbols_starts_nothing() {
    let mut receiver = Receiver::default();
    let events: Vec<Event> =
        short_packet().into_iter().filter_map(|chip| receiver.push(chip)).collect();
    assert_eq!(events, []);
}

fn delimited(words: [u32; 3]) -> Vec<Event> {
    let [zero, seven, ten] = words;
    let mut receiver = Receiver::default();
    chips(&[zero, zero, zero, zero, seven, ten])
        .into_iter()
        .filter_map(|chip| receiver.push(chip))
        .collect()
}

#[test]
fn a_delimiter_with_four_chips_in_each_32_inverted_starts_a_frame() {
    assert_eq!(delimited([0xd9c35221, 0x9c35221d, 0x748c9607]), [Event::Start]);
}

#[test]
fn a_delimiter_with_ten_chips_in_each_32_inverted_starts_nothing() {
    let words = [0xd9c351d1, 0x9c351d1d, 0x848c9604];
    let nibbles = words.map(|word| despread_soft(&chips(&[word]).try_into().unwrap()));
    assert_eq!(nibbles, [(0, 12.0), (7, 12.0), (10, 12.0)]);
    assert_eq!(delimited(words), []);
}
