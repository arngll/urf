// SPDX-License-Identifier: ISC

use rax25_wire::Monotonic;
use rustix::time::{ClockId, clock_gettime};

#[used]
#[unsafe(link_section = ".init_array")]
static FIND_THE_CLOCK_WHEN_LOADED: extern "C" fn() = find_the_clock;

extern "C" fn find_the_clock() {
    monotonic();
}

pub(crate) fn monotonic() -> Monotonic {
    let now = clock_gettime(ClockId::Monotonic);
    Monotonic::from_timespec(now.tv_sec, now.tv_nsec)
}
