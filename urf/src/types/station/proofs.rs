// SPDX-License-Identifier: ISC

use super::{Callsign, Error, Ssid};

fn any_ascii<const N: usize>() -> [u8; N] {
    let bytes: [u8; N] = kani::any();
    kani::assume(bytes.iter().all(u8::is_ascii));
    bytes
}

fn ascii_text<const N: usize>() {
    let bytes = any_ascii::<N>();
    let text = unsafe { std::str::from_utf8_unchecked(&bytes) };
    let first_bad = bytes.iter().find(|b| !b.is_ascii_alphanumeric()).map(|&b| char::from(b));
    match Callsign::new(text) {
        Ok(call) => {
            assert!((1..=6).contains(&N));
            assert!(first_bad.is_none());
            let folded = call.as_str().as_bytes();
            assert_eq!(folded.len(), N);
            for (i, &byte) in bytes.iter().enumerate() {
                assert_eq!(folded[i], byte.to_ascii_uppercase());
            }
        }
        Err(Error::Empty) => {
            assert_eq!(N, 0);
        }
        Err(Error::TooLong(echoed)) => {
            assert!(N > 6);
            assert!(echoed.as_bytes() == bytes.as_slice());
        }
        Err(Error::InvalidChar(bad)) => {
            assert!((1..=6).contains(&N));
            assert_eq!(first_bad, Some(bad));
        }
        Err(Error::SsidOutOfRange(_) | Error::InvalidSsid(_)) => unreachable!(),
    }
}

fn ascii_then_another_character<const N: usize>() {
    let prefix = any_ascii::<N>();
    let other: char = kani::any();
    kani::assume(!other.is_ascii());
    let mut bytes = [0u8; 10];
    bytes[..N].copy_from_slice(&prefix);
    let len = N + other.encode_utf8(&mut bytes[N..]).len();
    let text = unsafe { std::str::from_utf8_unchecked(&bytes[..len]) };
    let first_bad =
        prefix.iter().find(|b| !b.is_ascii_alphanumeric()).map_or(other, |&b| char::from(b));
    match Callsign::new(text) {
        Err(Error::TooLong(_)) => {
            assert!(len > 6);
        }
        Err(Error::InvalidChar(bad)) => {
            assert!(len <= 6);
            assert_eq!(bad, first_bad);
        }
        _ => unreachable!(),
    }
}

#[kani::proof]
#[kani::unwind(8)]
fn ascii_of_up_to_three_bytes_is_a_callsign_exactly_when_it_is_letters_and_digits() {
    ascii_text::<0>();
    ascii_text::<1>();
    ascii_text::<2>();
    ascii_text::<3>();
}

#[kani::proof]
#[kani::unwind(8)]
fn ascii_of_four_or_five_bytes_is_a_callsign_exactly_when_it_is_letters_and_digits() {
    ascii_text::<4>();
    ascii_text::<5>();
}

#[kani::proof]
#[kani::unwind(8)]
fn ascii_of_six_bytes_is_a_callsign_exactly_when_it_is_letters_and_digits() {
    ascii_text::<6>();
}

#[kani::proof]
#[kani::unwind(12)]
fn ascii_of_seven_to_ten_bytes_is_too_long_for_a_callsign() {
    ascii_text::<7>();
    ascii_text::<8>();
    ascii_text::<9>();
    ascii_text::<10>();
}

#[kani::proof]
#[kani::unwind(12)]
fn a_character_past_ascii_is_never_in_a_callsign() {
    ascii_then_another_character::<0>();
    ascii_then_another_character::<1>();
    ascii_then_another_character::<2>();
    ascii_then_another_character::<3>();
    ascii_then_another_character::<4>();
    ascii_then_another_character::<5>();
    ascii_then_another_character::<6>();
}

#[kani::proof]
fn an_ssid_is_a_byte_from_0_to_15() {
    let n: u8 = kani::any();
    match Ssid::from_repr(n) {
        Some(ssid) => {
            assert!(n <= 15);
            assert_eq!(u8::from(ssid), n);
            assert_eq!(ssid.as_u8(), n);
            assert_eq!(u8::from(ssid.flipped()), 15 - n);
            assert_eq!(ssid.flipped().flipped(), ssid);
        }
        None => {
            assert!(n > 15);
        }
    }
}
