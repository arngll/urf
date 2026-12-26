// SPDX-License-Identifier: ISC

use std::num::NonZeroU8;
use std::time::Duration;

pub mod codec;
#[cfg(feature = "packet-api")]
pub mod wire;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct T1(Duration);

impl T1 {
    pub const LEAST: Duration = Duration::from_secs(1);
    pub const MOST: Duration = Duration::from_secs(300);

    pub const fn new(length: Duration) -> Option<Self> {
        let nanos = length.as_nanos();
        if nanos >= Self::LEAST.as_nanos() && nanos <= Self::MOST.as_nanos() {
            Some(Self(length))
        } else {
            None
        }
    }

    pub fn nearest(length: Duration) -> Self {
        Self(length.clamp(Self::LEAST, Self::MOST))
    }

    pub const fn get(self) -> Duration {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct N2(NonZeroU8);

impl N2 {
    pub const MOST: u8 = 31;

    pub const fn new(tries: u8) -> Option<Self> {
        match NonZeroU8::new(tries) {
            Some(tries) if tries.get() <= Self::MOST => Some(Self(tries)),
            _ => None,
        }
    }

    pub const fn get(self) -> NonZeroU8 {
        self.0
    }
}
