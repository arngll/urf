// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::{Callsign, Id, Ssid};

pub fn id(call: &str) -> Id {
    Id::try_from(call).expect("a station")
}

/// One to six uppercase letters and digits.
pub fn any_callsign() -> impl Strategy<Value = Callsign> {
    "[A-Z0-9]{1,6}".prop_map(|text| Callsign::try_from(text.as_str()).unwrap())
}

/// Zero to fifteen.
pub fn any_ssid() -> impl Strategy<Value = Ssid> {
    (0u8..16).prop_map(|n| Ssid::from_repr(n).unwrap())
}

/// A callsign and an SSID.
pub fn any_id() -> impl Strategy<Value = Id> {
    (any_callsign(), any_ssid()).prop_map(|(call, ssid)| Id::new(call, ssid))
}
