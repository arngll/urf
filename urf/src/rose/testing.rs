// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::{Address, Digit, MaxCalls};

/// Ten decimal digits.
pub fn rose_address() -> impl Strategy<Value = Address> {
    prop::array::uniform10(0u8..10).prop_map(|digits| {
        Address::from_nibbles(digits.map(|d| Digit::try_from(d).expect("under ten")))
    })
}

pub fn max_calls() -> impl Strategy<Value = MaxCalls> {
    (1u32..=4095).prop_map(|calls| MaxCalls::try_from(calls).expect("within the range"))
}
