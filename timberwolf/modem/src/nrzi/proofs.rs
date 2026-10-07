// SPDX-License-Identifier: ISC

//! Proofs that NRZI decoding inverts encoding from any starting symbol,
//! and that a decoder that starts out of step with the encoder is wrong
//! about the first bit alone.

use super::{NrziDecoder, NrziEncoder};

/// Bits proved per stream.
const BITS: usize = 32;

/// The symbols an encoder starting at `start` sends for `bits`, decoded by
/// a decoder starting at `heard`.
fn decoded(start: bool, heard: bool, bits: &[bool; BITS]) -> [bool; BITS] {
    let mut encoder = NrziEncoder { last_symbol: start };
    let mut decoder = NrziDecoder { last_symbol: heard };
    bits.map(|bit| decoder.decode(encoder.encode(bit)))
}

#[kani::proof]
#[kani::unwind(33)]
fn decoding_an_encoding_gives_back_every_bit() {
    let start: bool = kani::any();
    let bits: [bool; BITS] = kani::any();
    assert_eq!(decoded(start, start, &bits), bits);
}

#[kani::proof]
#[kani::unwind(33)]
fn a_decoder_out_of_step_errs_on_the_first_bit_alone() {
    let (start, heard): (bool, bool) = kani::any();
    let bits: [bool; BITS] = kani::any();
    let recovered = decoded(start, heard, &bits);
    assert_eq!(recovered[0], bits[0] == (start == heard));
    assert_eq!(recovered[1..], bits[1..]);
}

/// Each symbol is the starting one, flipped once for every zero sent so
/// far: a one is no transition and a zero is one.
#[kani::proof]
#[kani::unwind(33)]
fn a_symbol_flips_once_for_every_zero_sent() {
    let start: bool = kani::any();
    let bits: [bool; BITS] = kani::any();
    let mut encoder = NrziEncoder { last_symbol: start };
    let mut flipped = start;
    for bit in bits {
        flipped ^= !bit;
        assert_eq!(encoder.encode(bit), flipped);
    }
}
