// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::WireId;
use crate::types::station::Id;

/// An address subfield with any C/H bit and any reserved bits.
pub fn wire_id() -> impl Strategy<Value = WireId> {
    (any::<Id>(), any::<bool>(), 0u8..4).prop_map(|(id, c_or_h, reserved)| WireId {
        id,
        c_or_h,
        reserved,
    })
}
