//! A delay line: the latest samples of a stream, held in a circular buffer
//! so that taking a sample moves none.  The write position marks the
//! oldest sample, so the line oldest first is the buffer from there on,
//! then the buffer up to it: two runs a dot product reads without copying.

use std::num::NonZeroUsize;

pub(crate) struct DelayLine {
    samples: Vec<f32>,
    /// Where the next sample goes, over the oldest.
    next: usize,
}

impl DelayLine {
    /// A line of `len` samples, zero until that many are pushed.
    pub(crate) fn new(len: NonZeroUsize) -> Self {
        Self {
            samples: vec![0.0; len.get()],
            next: 0,
        }
    }

    /// Take `sample` in place of the oldest.
    pub(crate) fn push(&mut self, sample: f32) {
        self.samples[self.next] = sample;
        self.next += 1;
        if self.next == self.samples.len() {
            self.next = 0;
        }
    }

    /// The line oldest first, as the two runs of the buffer it lies in.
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
                assert_eq!(
                    oldest_first(&line),
                    stream[count..],
                    "{len} samples, {count} pushed"
                );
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
