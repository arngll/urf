//! A delay line, which holds the latest samples of a stream.
//!
//! The samples are in a circular buffer, so adding one does not move the
//! others.  The write position is also the position of the oldest sample.
//! In order from the oldest, the line is therefore the part of the buffer
//! from the write position to the end, followed by the part before it.  A
//! dot product can read these two slices without copying them.

use std::num::NonZeroUsize;

pub(crate) struct DelayLine {
    samples: Vec<f32>,
    /// The index that the next sample is written to, which holds the oldest
    /// one.
    next: usize,
}

impl DelayLine {
    /// Creates a line of `len` samples, all zero.
    pub(crate) fn new(len: NonZeroUsize) -> Self {
        Self { samples: vec![0.0; len.get()], next: 0 }
    }

    /// Adds `sample`, replacing the oldest one.
    pub(crate) fn push(&mut self, sample: f32) {
        self.samples[self.next] = sample;
        self.next += 1;
        if self.next == self.samples.len() {
            self.next = 0;
        }
    }

    pub(crate) fn clear(&mut self) {
        self.samples.fill(0.0);
        self.next = 0;
    }

    /// Returns the samples from oldest to newest, as two consecutive
    /// slices.
    pub(crate) fn oldest_first(&self) -> (&[f32], &[f32]) {
        let (newest, oldest) = self.samples.split_at(self.next);
        (oldest, newest)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_line_reads_its_latest_samples_oldest_first() {
        let mut line = DelayLine::new(NonZeroUsize::new(3).unwrap());
        assert_eq!(line.oldest_first(), (&[0.0; 3][..], &[][..]));
        for sample in [1.0, 2.0, 3.0, 4.0] {
            line.push(sample);
        }
        assert_eq!(line.oldest_first(), (&[2.0, 3.0][..], &[4.0][..]));
    }

    fn oldest_first(line: &DelayLine) -> Vec<f32> {
        let (oldest, newest) = line.oldest_first();
        [oldest, newest].concat()
    }

    #[test]
    fn a_line_of_one_to_four_samples_reads_back_its_latest_samples_past_a_second_wrap() {
        for len in 1..=4 {
            for count in 0..=2 * len + 1 {
                let pushed: Vec<f32> = (1..=count).map(|n| n as f32).collect();
                let mut line = DelayLine::new(NonZeroUsize::new(len).unwrap());
                for &sample in &pushed {
                    line.push(sample);
                }
                let stream: Vec<f32> = std::iter::repeat_n(0.0, len).chain(pushed).collect();
                assert_eq!(oldest_first(&line), stream[count..], "{len} samples, {count} pushed");
            }
        }
    }

    #[test]
    fn a_four_sample_line_pushed_nine_reads_back_the_last_four() {
        let mut line = DelayLine::new(NonZeroUsize::new(4).unwrap());
        for sample in [7.0, -1.5, 0.25, 3.0, 9.0, -8.0, 0.5, 6.0, -2.0] {
            line.push(sample);
        }
        assert_eq!(line.oldest_first(), (&[-8.0, 0.5, 6.0][..], &[-2.0][..]));
    }

    fn line_and_samples() -> impl Strategy<Value = (NonZeroUsize, Vec<u32>)> {
        (1..=64usize).prop_flat_map(|len| {
            (
                Just(NonZeroUsize::new(len).unwrap()),
                prop::collection::vec(any::<u32>(), 0..=3 * len),
            )
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_line_reads_back_its_latest_samples_oldest_first((len, pushed) in line_and_samples()) {
            let mut line = DelayLine::new(len);
            for &bits in &pushed {
                line.push(f32::from_bits(bits));
            }
            let stream: Vec<u32> = std::iter::repeat_n(0, len.get()).chain(pushed.iter().copied()).collect();
            let read: Vec<u32> = oldest_first(&line).iter().map(|sample| sample.to_bits()).collect();
            prop_assert_eq!(read, &stream[pushed.len()..]);
        }
    }
}
