// SPDX-License-Identifier: ISC

use super::{NUM_STATES, Trellis, branch_metric};

const DELAY: usize = 35;

pub struct Stream {
    trellis: Trellis,
    metrics: [f32; NUM_STATES],
    survivors: [[u8; NUM_STATES]; DELAY],
    next: usize,
    warmup: usize,
    gain: f32,
}

impl Default for Stream {
    fn default() -> Self {
        let mut metrics = [f32::NEG_INFINITY; NUM_STATES];
        metrics[0] = 0.0;
        Self {
            trellis: Trellis::new(),
            metrics,
            survivors: [[0; NUM_STATES]; DELAY],
            next: 0,
            warmup: DELAY,
            gain: 0.0,
        }
    }
}

impl Stream {
    pub fn gain(&self) -> f32 {
        self.gain
    }

    pub fn push(&mut self, llr0: f32, llr1: f32) -> Option<bool> {
        let mut metrics = [f32::NEG_INFINITY; NUM_STATES];
        for (state, (a, b)) in self.trellis.transitions.iter().enumerate() {
            let ma = self.metrics[usize::from(a.prev)]
                + branch_metric(llr0, llr1, a.output.0, a.output.1);
            let mb = self.metrics[usize::from(b.prev)]
                + branch_metric(llr0, llr1, b.output.0, b.output.1);
            let (metric, previous) = if ma >= mb { (ma, a.prev) } else { (mb, b.prev) };
            metrics[state] = metric;
            self.survivors[self.next][state] = previous;
        }
        let mut state = 0;
        for candidate in 1..NUM_STATES {
            if metrics[candidate] > metrics[state] {
                state = candidate;
            }
        }
        let best = metrics[state];
        self.metrics = metrics.map(|metric| metric - best);
        self.gain = best;
        self.next = (self.next + 1) % DELAY;
        if self.warmup > 0 {
            self.warmup -= 1;
            return None;
        }
        for back in 0..DELAY {
            let row = (self.next + DELAY - 1 - back) % DELAY;
            state = usize::from(self.survivors[row][state]);
        }
        Some(state & 0x20 != 0)
    }
}
