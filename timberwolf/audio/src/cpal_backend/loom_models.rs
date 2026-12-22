// SPDX-License-Identifier: ISC

//! A loom model of the output callback running while the writer computes
//! how much of its transmission is left to play.  Loom checks every
//! interleaving of the two.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use loom::sync::atomic::AtomicUsize;

use super::*;

/// A model of the ring buffer that has only its count of queued samples,
/// which is all that both threads read. ringbuf publishes that count with
/// release ordering and reads it with acquire ordering.
#[derive(Clone)]
struct Ring(Arc<AtomicUsize>);

impl Queued for Ring {
    fn queued(&self) -> usize {
        self.0.load(Ordering::Acquire)
    }
}

impl Drain for Ring {
    fn drain(&mut self, out: &mut [f32]) -> usize {
        let taken = self.queued().min(out.len());
        out[..taken].fill(0.5);
        self.0.fetch_sub(taken, Ordering::Release);
        taken
    }
}

const RATE: f64 = 48000.0;

/// The number of samples queued at the end of a transmission: 10 ms of
/// audio.
const LAST: usize = 480;

/// The writer computes how long is left to play while the callback takes
/// the last samples from the queue.  In every interleaving, the result is
/// at least the 10 ms that the device still has to play.
#[test]
fn the_writer_never_counts_less_than_the_device_has_to_play() {
    loom::model(|| {
        let ring = Ring(Arc::new(AtomicUsize::new(LAST)));
        let sounding = Arc::new(Sounding::new(RATE));
        let callback = {
            let (mut ring, sounding) = (ring.clone(), Arc::clone(&sounding));
            loom::thread::spawn(move || {
                let mut out = [0.0; 1024];
                play(&mut ring, &sounding, &mut out, Duration::ZERO, Duration::ZERO);
            })
        };
        // The writer has a thread of its own, as the TX thread does.  In
        // loom 0.7 the model's main thread is interleaved with the others
        // only after its first access.
        let writer = loom::thread::spawn(move || remaining(&ring, &sounding, Duration::ZERO));
        let left = writer.join().expect("the writer");
        callback.join().expect("the callback");
        assert!(left >= Duration::from_millis(10), "the writer counts {left:?} left to play");
    });
}
