// SPDX-License-Identifier: ISC

//! Every interleaving of the output callback with the writer asking how
//! long its transmission has left to play.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use loom::sync::atomic::AtomicUsize;

use super::*;

/// The ring buffer as the two threads see it: its count of queued
/// samples, which ringbuf publishes with release ordering and reads
/// with acquire ordering.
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

/// The last 10 ms of a transmission, queued.
const LAST: usize = 480;

/// However the callback taking the last samples interleaves with the
/// writer asking how long they have to play, the writer never counts
/// less than the 10 ms the device still has to play.
#[test]
#[ignore = "timberwolf-z1r.8: the callback records when the device finishes only after it takes the samples"]
fn the_writer_never_counts_less_than_the_device_has_to_play() {
    loom::model(|| {
        let ring = Ring(Arc::new(AtomicUsize::new(LAST)));
        let sounding = Arc::new(Sounding::new(RATE));
        let callback = {
            let (mut ring, sounding) = (ring.clone(), Arc::clone(&sounding));
            loom::thread::spawn(move || {
                let mut out = [0.0; 1024];
                play(
                    &mut ring,
                    &sounding,
                    &mut out,
                    Duration::ZERO,
                    Duration::ZERO,
                );
            })
        };
        // The writer runs on a thread of its own, as the TX thread does:
        // loom 0.7 interleaves the model's main thread with the others
        // only after its first access.
        let writer = loom::thread::spawn(move || remaining(&ring, &sounding, Duration::ZERO));
        let left = writer.join().expect("the writer");
        callback.join().expect("the callback");
        assert!(
            left >= Duration::from_millis(10),
            "the writer counts {left:?} left to play"
        );
    });
}
