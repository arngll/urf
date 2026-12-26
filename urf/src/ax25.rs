// SPDX-License-Identifier: ISC

use std::time::Duration;

pub mod codec;
#[cfg(feature = "packet-api")]
pub mod wire;

pub const N2_MOST: u8 = 31;
pub const T1_MOST: Duration = Duration::from_secs(300);
