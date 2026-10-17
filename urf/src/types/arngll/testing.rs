// SPDX-License-Identifier: ISC

use super::HamAddr;

pub fn ham(call: &str) -> HamAddr {
    HamAddr::try_from_callsign(call).expect("a callsign HAM-64 holds")
}
