// SPDX-License-Identifier: ISC

//! The synchronization primitives the daemon's threads share state
//! through: std's, or loom's when the loom models run
//! (`--cfg timberwolf_loom`, tools/loom.sh), so that every interleaving
//! of the threads they model is explored.

#[cfg(timberwolf_loom)]
pub(crate) use loom::sync::{Mutex, atomic::AtomicBool};
#[cfg(not(timberwolf_loom))]
pub(crate) use std::sync::{Mutex, atomic::AtomicBool};

/// Channels between threads: crossbeam's, or, under loom, a stand-in
/// for them built on loom's primitives.
#[cfg(timberwolf_loom)]
pub(crate) mod channel;
#[cfg(not(timberwolf_loom))]
pub(crate) mod channel {
    #[cfg(test)]
    pub(crate) use crossbeam_channel::unbounded;
    pub(crate) use crossbeam_channel::{Receiver, Sender, bounded};
}

/// Wait for a thread that has nothing to do yet: a short sleep, or,
/// under loom, a yield that lets the model run the other threads.
pub(crate) fn idle(duration: std::time::Duration) {
    #[cfg(timberwolf_loom)]
    {
        let _ = duration;
        loom::thread::yield_now();
    }
    #[cfg(not(timberwolf_loom))]
    std::thread::sleep(duration);
}
