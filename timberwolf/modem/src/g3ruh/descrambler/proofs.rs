// SPDX-License-Identifier: ISC

//! Proofs that the scrambler sends each bit plus the bits it sent 12 and
//! 17 bits before (x^17 + x^12 + 1), that the descrambler inverts it from
//! any common state, and that it locks to a scrambler in any state within
//! seventeen bits.

use super::{G3ruhDescrambler, G3ruhScrambler, REGISTER_LEN, REGISTER_MASK};

/// Bits proved per stream: a register's length to lock, then as many
/// again.
const BITS: usize = 2 * REGISTER_LEN as usize;

/// Any register state.
fn state() -> u32 {
    let state: u32 = kani::any();
    kani::assume(state & !REGISTER_MASK == 0);
    state
}

#[kani::proof]
#[kani::unwind(35)]
fn a_scrambled_bit_is_the_data_plus_the_bits_sent_twelve_and_seventeen_before() {
    let start = state();
    let data: [bool; BITS] = kani::any();
    let mut scrambler = G3ruhScrambler { shift_reg: start };
    // Bit k of the starting register stands for the bit sent k + 1 before.
    let sent_before = |sent: &[bool], k: usize, back: usize| {
        if back <= k {
            sent[k - back]
        } else {
            start >> (back - k - 1) & 1 == 1
        }
    };
    let mut sent = [false; BITS];
    for (k, &bit) in data.iter().enumerate() {
        sent[k] = scrambler.scramble_bit(bit);
        assert_eq!(
            sent[k],
            bit ^ sent_before(&sent, k, 12) ^ sent_before(&sent, k, 17)
        );
        assert_eq!(scrambler.shift_reg & !REGISTER_MASK, 0);
    }
}

#[kani::proof]
#[kani::unwind(35)]
fn descrambling_from_the_scramblers_state_gives_back_every_bit() {
    let start = state();
    let data: [bool; BITS] = kani::any();
    let mut scrambler = G3ruhScrambler { shift_reg: start };
    let mut descrambler = G3ruhDescrambler { shift_reg: start };
    for bit in data {
        assert_eq!(descrambler.descramble_bit(scrambler.scramble_bit(bit)), bit);
    }
}

#[kani::proof]
#[kani::unwind(35)]
fn the_descrambler_locks_within_seventeen_bits_from_any_state() {
    let data: [bool; BITS] = kani::any();
    let mut scrambler = G3ruhScrambler { shift_reg: state() };
    let mut descrambler = G3ruhDescrambler { shift_reg: state() };
    for (k, bit) in data.into_iter().enumerate() {
        let recovered = descrambler.descramble_bit(scrambler.scramble_bit(bit));
        if k >= REGISTER_LEN as usize {
            assert_eq!(recovered, bit);
        }
    }
}
