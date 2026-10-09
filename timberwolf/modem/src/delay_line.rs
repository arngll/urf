//! A delay line: the latest samples of a stream, held in a circular buffer
//! so that taking a sample moves none.  The write position marks the
//! oldest sample, so the line oldest first is the buffer from there on,
//! then the buffer up to it: two runs a dot product reads without copying.

use std::num::NonZeroUsize;

#[cfg(kani)]
mod proofs;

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
}
