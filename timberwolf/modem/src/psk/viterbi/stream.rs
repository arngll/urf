// SPDX-License-Identifier: ISC

use super::{NUM_STATES, Trellis, best_state, start};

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
        Self {
            trellis: Trellis::new(),
            metrics: start(),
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
        let metrics = self.trellis.step(llr0, llr1, &self.metrics, &mut self.survivors[self.next]);
        let mut state = best_state(&metrics);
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
