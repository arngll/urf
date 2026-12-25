// SPDX-License-Identifier: ISC

use rustix::time::{ClockId, clock_gettime};

const NANOSECONDS_PER_SECOND: u64 = 1_000_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Monotonic {
    pub nanoseconds: u64,
}

impl Monotonic {
    pub fn from_timespec(seconds: i64, nanoseconds: i64) -> Self {
        let seconds = u64::try_from(seconds).unwrap_or(0);
        let nanoseconds = u64::try_from(nanoseconds).unwrap_or(0);
        let total = seconds.saturating_mul(NANOSECONDS_PER_SECOND).saturating_add(nanoseconds);
        Self { nanoseconds: total }
    }
}

pub fn monotonic() -> Monotonic {
    let now = clock_gettime(ClockId::Monotonic);
    Monotonic::from_timespec(now.tv_sec, now.tv_nsec)
}
