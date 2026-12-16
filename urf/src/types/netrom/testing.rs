// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::Alias;

/// Six characters as a NODES broadcast holds them, spaces and all.
pub fn alias() -> impl Strategy<Value = Alias> {
    prop::collection::vec(0x20u8..=0x7A, 6).prop_map(|bytes| {
        Alias::try_from(<[u8; 6]>::try_from(bytes).expect("six bytes")).expect("an alias's range")
    })
}
