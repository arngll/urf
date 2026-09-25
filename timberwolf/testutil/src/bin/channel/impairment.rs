// SPDX-License-Identifier: MIT

use twmodem::iq::Iq;

pub(crate) fn frequency(samples: &[Iq], _: f64, _: f64) -> Vec<Iq> {
    samples.to_vec()
}

pub(crate) fn analytic(samples: &[f32]) -> Vec<Iq> {
    samples.iter().map(|&re| Iq::new(re, 0.0)).collect()
}

pub(crate) fn drift(samples: &[Iq], _: f64) -> Vec<Iq> {
    samples.to_vec()
}

pub(crate) fn deemphasis(samples: &[Iq], _: f64) -> Vec<Iq> {
    samples.to_vec()
}

pub(crate) fn noise(samples: &[Iq], _: f64, _: bool) -> Vec<Iq> {
    samples.to_vec()
}
