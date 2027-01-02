// SPDX-License-Identifier: ISC

use aprsd_client::Symbol;
use proptest::prelude::*;
use urf::geo::Position;

pub(crate) fn symbol() -> impl Strategy<Value = Symbol> {
    let table = prop_oneof![Just(b'/'), Just(b'\\'), b'0'..=b'9', b'A'..=b'Z'];
    (table, b'!'..=b'~').prop_map(|(table, code)| Symbol::try_new(table, code).unwrap())
}

pub(crate) fn position() -> impl Strategy<Value = Position> {
    let lat = prop_oneof![Just(-90.0), Just(90.0), -90.0..=90.0f64];
    let lon = prop_oneof![Just(-180.0), Just(180.0), -180.0..=180.0f64];
    (lat, lon).prop_map(|(lat, lon)| Position::new(lat, lon))
}

pub(crate) fn object_name() -> impl Strategy<Value = String> {
    prop_oneof!["[ -~]{0,8}[!-~]", " [ -~]{0,7}[!-~]"]
}
