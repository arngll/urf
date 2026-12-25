// SPDX-License-Identifier: ISC

use std::panic::{AssertUnwindSafe, catch_unwind};

use super::*;

struct Broken;

impl AudioInput for Broken {
    fn read(&mut self, _: &mut [f32]) -> usize {
        panic!("the driver is broken")
    }
}

#[test]
fn a_clear_channel_whose_reader_panics_reads_busy() {
    let dcd_active = AtomicBool::new(false);
    let read = catch_unwind(AssertUnwindSafe(|| {
        run_reader(
            "test-panic",
            MONO,
            card(Broken),
            &mut SystemClock,
            &Mutex::new(ChannelTelemetry::new()),
            &dcd_active,
            &broadcast::channel(1).0,
            &[],
            &AtomicBool::new(false),
            50.0,
            None,
        )
    }));
    assert!(read.is_err());
    assert!(dcd_active.load(Ordering::Relaxed));
}
