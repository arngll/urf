// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::{Address, Digit};

/// Ten decimal digits.
pub fn rose_address() -> impl Strategy<Value = Address> {
    prop::array::uniform10(0u8..10).prop_map(|digits| {
        Address::from_nibbles(digits.map(|d| Digit::try_from(d).expect("under ten")))
    })
}
