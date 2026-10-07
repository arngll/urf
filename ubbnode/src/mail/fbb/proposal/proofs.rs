// SPDX-License-Identifier: ISC

use super::{Checksum, ProposalError};

fn hex_digit(nibble: u8, upper: bool) -> u8 {
    match nibble {
        0..=9 => b'0' + nibble,
        _ if upper => b'A' + nibble - 10,
        _ => b'a' + nibble - 10,
    }
}

fn adds_its_bytes_and_its_cr(start: u8, line: &str) {
    let mut sum = Checksum(start);
    sum.add_line(line);
    let added = line.bytes().map(u32::from).sum::<u32>() + u32::from(start) + u32::from(b'\r');
    assert_eq!(u32::from(sum.0), added % 256);
}

#[kani::proof]
#[kani::unwind(10)]
fn an_ascii_line_of_up_to_8_bytes_adds_each_byte_and_its_cr_to_the_sum() {
    let bytes: [u8; 8] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= bytes.len());
    kani::assume(bytes.iter().all(u8::is_ascii));
    adds_its_bytes_and_its_cr(kani::any(), unsafe { std::str::from_utf8_unchecked(&bytes[..len]) });
}

#[kani::proof]
#[kani::unwind(10)]
fn a_line_of_any_two_characters_adds_each_byte_and_its_cr_to_the_sum() {
    let (first, second): (char, char) = (kani::any(), kani::any());
    let mut bytes = [0u8; 8];
    let len = first.encode_utf8(&mut bytes).len();
    let len = len + second.encode_utf8(&mut bytes[len..]).len();
    adds_its_bytes_and_its_cr(kani::any(), unsafe { std::str::from_utf8_unchecked(&bytes[..len]) });
}

#[kani::proof]
#[kani::unwind(8)]
fn a_trailer_verifies_exactly_when_it_cancels_the_sum() {
    let sum = Checksum(kani::any());
    let trailer: u8 = kani::any();
    let line = [
        b'F',
        b'>',
        b' ',
        hex_digit(trailer >> 4, kani::any()),
        hex_digit(trailer & 0xF, kani::any()),
    ];
    match sum.verify(unsafe { std::str::from_utf8_unchecked(&line) }) {
        Ok(()) => {
            assert_eq!(sum.0.wrapping_add(trailer), 0);
        }
        Err(ProposalError::ChecksumMismatch { sum: said, trailer: read }) => {
            assert_ne!(sum.0.wrapping_add(trailer), 0);
            assert_eq!(said, sum.0);
            assert_eq!(read, trailer);
        }
        Err(_) => unreachable!(),
    }
}
