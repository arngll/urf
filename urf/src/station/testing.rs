// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::{Callsign, Id, Ssid};

pub fn id(call: &str) -> Id {
    Id::try_from(call).expect("a station")
}

pub fn who(text: &str) -> Callsign {
    Callsign::of(text).unwrap()
}

/// One to six uppercase letters and digits.
impl Arbitrary for Callsign {
    type Parameters = ();
    type Strategy = BoxedStrategy<Self>;

    fn arbitrary_with((): Self::Parameters) -> Self::Strategy {
        "[A-Z0-9]{1,6}".prop_map(|text| Callsign::try_from(text.as_str()).unwrap()).boxed()
    }
}

/// Zero to fifteen.
impl Arbitrary for Ssid {
    type Parameters = ();
    type Strategy = BoxedStrategy<Self>;

    fn arbitrary_with((): Self::Parameters) -> Self::Strategy {
        (0u8..16).prop_map(|n| Ssid::from_repr(n).unwrap()).boxed()
    }
}

/// A callsign and an SSID.
impl Arbitrary for Id {
    type Parameters = ();
    type Strategy = BoxedStrategy<Self>;

    fn arbitrary_with((): Self::Parameters) -> Self::Strategy {
        (any::<Callsign>(), any::<Ssid>()).prop_map(|(call, ssid)| Id::new(call, ssid)).boxed()
    }
}
