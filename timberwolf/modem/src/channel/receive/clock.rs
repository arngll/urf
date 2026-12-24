// SPDX-License-Identifier: ISC

use std::ops::Range;

pub(super) struct SampleClock {
    processed: u64,
    samples_per_symbol: f64,
}

impl SampleClock {
    pub(super) fn new(samples_per_symbol: f32) -> Self {
        Self { processed: 0, samples_per_symbol: f64::from(samples_per_symbol) }
    }

    pub(super) fn samples_per_symbol(&self) -> f64 {
        self.samples_per_symbol
    }

    pub(super) fn advance(&mut self, samples: usize) {
        self.processed += samples as u64;
    }

    pub(super) fn symbol_ends(&self, count: usize) -> impl Iterator<Item = f64> + use<> {
        ends(self.processed as f64, count, self.samples_per_symbol)
    }
}

pub(super) fn ends(last: f64, count: usize, apart: f64) -> impl Iterator<Item = f64> + use<> {
    (0..count).rev().map(move |after| last - after as f64 * apart)
}

pub(super) fn stretch(ended: f64, bits: usize, samples_per_bit: f64) -> Range<u64> {
    let began = ended - bits as f64 * samples_per_bit;
    began as u64..ended.ceil() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_symbol_of_a_slice_ends_at_its_last_sample_and_the_rest_a_symbol_apart() {
        let mut clock = SampleClock::new(40.0);
        clock.advance(1024);
        assert_eq!(clock.symbol_ends(3).collect::<Vec<_>>(), [944.0, 984.0, 1024.0]);
        clock.advance(100);
        assert_eq!(clock.symbol_ends(2).collect::<Vec<_>>(), [1084.0, 1124.0]);
        assert_eq!(clock.symbol_ends(0).count(), 0);
    }

    #[test]
    fn a_stretch_is_as_long_as_its_bits_and_covers_every_sample_it_touches() {
        assert_eq!(stretch(1000.0, 10, 40.0), 600..1000);
        assert_eq!(stretch(100.5, 9, 4.5), 60..101);
        assert_eq!(stretch(100.0, 10, 40.0), 0..100);
    }
}
