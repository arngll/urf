// SPDX-License-Identifier: ISC

use rax25_wire::Monotonic;
use rustix::time::{ClockId, clock_gettime};

pub(crate) fn monotonic() -> Monotonic {
    let now = clock_gettime(ClockId::Monotonic);
    Monotonic::from_timespec(now.tv_sec, now.tv_nsec)
}
