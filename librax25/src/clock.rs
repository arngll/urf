// SPDX-License-Identifier: ISC

pub(crate) use rax25_wire::monotonic;

#[used]
#[unsafe(link_section = ".init_array")]
static FIND_THE_CLOCK_WHEN_LOADED: extern "C" fn() = find_the_clock;

extern "C" fn find_the_clock() {
    monotonic();
}
