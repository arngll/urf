// SPDX-License-Identifier: ISC

use super::{impairment, matrix::Case};
use twmodem::{channel::Signal, iq::Iq};

pub(super) fn apply(signal: Signal, case: Case, seed: u64) -> Signal {
    if case.snr_db.is_none() {
        return signal;
    }
    let complex = matches!(signal, Signal::Iq(_));
    let mut samples = match signal {
        Signal::Iq(samples) => samples,
        Signal::Real(samples) if case.frequency_hz != 0 => impairment::analytic(&samples),
        Signal::Real(samples) => samples.into_iter().map(|re| Iq::new(re, 0.0)).collect(),
    };
    if case.deemphasis {
        samples =
            impairment::deemphasis(&samples, (-std::f64::consts::TAU * 300.0 / 48000.0).exp());
    }
    if case.frequency_hz != 0 {
        samples = impairment::frequency(&samples, f64::from(case.frequency_hz), 48000.0);
    }
    if !complex {
        samples.iter_mut().for_each(|sample| sample.im = 0.0);
    }
    samples = impairment::drift(&samples, f64::from(case.drift_ppm));
    if let Some(snr) = case.snr_db {
        samples = impairment::noise(&samples, f64::from(snr), complex, seed);
    }
    if complex {
        Signal::Iq(samples)
    } else {
        Signal::Real(samples.into_iter().map(|sample| sample.re).collect())
    }
}
