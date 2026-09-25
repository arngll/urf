// SPDX-License-Identifier: MIT

pub(super) struct Delay {
    samples: Vec<f32>,
    position: usize,
    fraction: f32,
}

impl Delay {
    pub(super) fn new(samples: f32) -> Self {
        Self {
            samples: vec![0.0; samples.floor() as usize + 2],
            position: 0,
            fraction: samples.fract(),
        }
    }

    pub(super) fn push(&mut self, sample: f32) -> f32 {
        self.samples[self.position] = sample;
        let older = (self.position + 1) % self.samples.len();
        let newer = (self.position + 2) % self.samples.len();
        self.position = older;
        (1.0 - self.fraction) * self.samples[newer] + self.fraction * self.samples[older]
    }
}
