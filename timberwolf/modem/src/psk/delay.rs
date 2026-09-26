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
