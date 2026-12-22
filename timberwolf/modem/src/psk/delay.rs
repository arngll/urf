// SPDX-License-Identifier: ISC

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

/// A delay line with a delay of a whole number of samples.
pub(super) struct Line<T> {
    samples: Vec<T>,
    /// The index of the oldest sample, which is where the next one is
    /// written.
    next: usize,
}

impl<T: Copy + Default> Line<T> {
    /// Creates a line of `samples` samples (at least one), all zero.
    pub(super) fn new(samples: usize) -> Self {
        Self { samples: vec![T::default(); samples.max(1)], next: 0 }
    }

    /// Adds `sample` and returns the one it replaces, which was added one
    /// line length earlier.
    pub(super) fn push(&mut self, sample: T) -> T {
        let oldest = std::mem::replace(&mut self.samples[self.next], sample);
        self.next = (self.next + 1) % self.samples.len();
        oldest
    }

    /// Returns whether the write position has just wrapped to the start of
    /// the buffer.  This happens once in every `len()` samples.
    pub(super) fn wrapped(&self) -> bool {
        self.next == 0
    }

    /// Returns the samples in the line, in no particular order.
    pub(super) fn held(&self) -> &[T] {
        &self.samples
    }

    /// Returns the sample that was added `age` samples before the most
    /// recent one.  `ago(0)` is the most recent.  `age` must be less than
    /// the line's length.
    pub(super) fn ago(&self, age: usize) -> T {
        let len = self.samples.len();
        self.samples[(self.next + len - 1 - age) % len]
    }

    pub(super) fn len(&self) -> usize {
        self.samples.len()
    }
}

#[cfg(test)]
mod properties {
    use proptest::prelude::*;

    use super::*;
    use crate::strategy::{self, UNIT_ROUNDOFF, samples};

    fn run(delay: f32, x: &[f32]) -> Vec<f32> {
        let mut line = Delay::new(delay);
        x.iter().map(|&sample| line.push(sample)).collect()
    }

    fn at(x: &[f32], index: isize) -> f32 {
        usize::try_from(index).map_or(0.0, |index| x[index])
    }

    proptest! {
        #![proptest_config(strategy::config())]

        #[test]
        fn a_line_is_its_input_its_length_late(d in 1usize..=40, x in samples(0..=256)) {
            let mut line = Line::new(d);
            let delayed: Vec<f32> = x.iter().map(|&sample| line.push(sample)).collect();
            let expected: Vec<f32> = (0..x.len() as isize).map(|n| at(&x, n - d as isize)).collect();
            prop_assert_eq!(delayed, expected);
            let held: Vec<f32> = (0..d.min(x.len())).map(|age| line.ago(age)).collect();
            let expected: Vec<f32> = x.iter().rev().take(d).copied().collect();
            prop_assert_eq!(held, expected);
        }

        #[test]
        fn a_whole_delay_is_the_input_that_many_samples_late(d in 0usize..=40, x in samples(0..=256)) {
            let expected: Vec<f32> = (0..x.len() as isize).map(|n| at(&x, n - d as isize)).collect();
            prop_assert_eq!(run(d as f32, &x), expected);
        }

        #[test]
        fn a_fractional_delay_interpolates_between_its_neighbors(
            d in 0.0f32..=40.0,
            x in samples(0..=256),
        ) {
            let whole = d.floor() as isize;
            let fraction = f64::from(d.fract());
            for (n, output) in run(d, &x).into_iter().enumerate() {
                let (newer, older) = (at(&x, n as isize - whole), at(&x, n as isize - whole - 1));
                let exact = (1.0 - fraction) * f64::from(newer) + fraction * f64::from(older);
                let tolerance = 2.0 * UNIT_ROUNDOFF * (f64::from(newer.abs()) + f64::from(older.abs()));
                prop_assert!((f64::from(output) - exact).abs() <= tolerance,
                    "sample {n}: {output} against {exact}");
            }
        }
    }
}
