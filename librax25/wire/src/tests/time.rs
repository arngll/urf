// SPDX-License-Identifier: ISC

use rustix::time::{ClockId, clock_gettime};

use crate::{Monotonic, monotonic};

#[test]
fn monotonic_reads_the_clock_that_linux_calls_clock_monotonic() {
    let before = clock_gettime(ClockId::Monotonic);
    let read = monotonic();
    let after = clock_gettime(ClockId::Monotonic);
    let before = Monotonic::from_timespec(before.tv_sec, before.tv_nsec);
    let after = Monotonic::from_timespec(after.tv_sec, after.tv_nsec);
    assert!((before..=after).contains(&read), "{read:?} is not in {before:?}..={after:?}");
}
