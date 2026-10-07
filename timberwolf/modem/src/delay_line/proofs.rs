// SPDX-License-Identifier: ISC

//! Proof that the delay line's index arithmetic stays in bounds and that
//! it reads back, oldest first, the latest samples pushed, for lines of
//! one to four samples and every stream up to twice their length and one
//! more, so past a second wrap.

use std::num::NonZeroUsize;

use super::DelayLine;

fn reads_back_its_latest_samples_oldest_first<const LEN: usize>() {
    // Small integers stand for samples: each is an exact float, and they
    // tell apart every place a sample can land.
    let pushed: [u8; 9] = kani::any();
    let count: usize = kani::any();
    kani::assume(count <= 2 * LEN + 1);

    let mut line = DelayLine::new(NonZeroUsize::new(LEN).unwrap());
    for &sample in &pushed[..count] {
        line.push(f32::from(sample));
    }

    // The stream as the line sees it: LEN zeros, then what was pushed.
    let mut stream = [0; 13];
    stream[LEN..LEN + count].copy_from_slice(&pushed[..count]);
    let latest = &stream[count..count + LEN];

    let (oldest, newest) = line.oldest_first();
    assert_eq!(oldest.len() + newest.len(), LEN);
    for (sample, &expected) in oldest.iter().chain(newest).zip(latest) {
        assert_eq!(*sample, f32::from(expected));
    }
}

#[kani::proof]
#[kani::unwind(10)]
fn a_one_sample_line_reads_back_its_latest_sample() {
    reads_back_its_latest_samples_oldest_first::<1>();
}

#[kani::proof]
#[kani::unwind(10)]
fn a_two_sample_line_reads_back_its_latest_samples_oldest_first() {
    reads_back_its_latest_samples_oldest_first::<2>();
}

#[kani::proof]
#[kani::unwind(10)]
fn a_three_sample_line_reads_back_its_latest_samples_oldest_first() {
    reads_back_its_latest_samples_oldest_first::<3>();
}

#[kani::proof]
#[kani::unwind(10)]
fn a_four_sample_line_reads_back_its_latest_samples_oldest_first() {
    reads_back_its_latest_samples_oldest_first::<4>();
}
