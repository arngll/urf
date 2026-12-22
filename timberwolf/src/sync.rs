// SPDX-License-Identifier: ISC

//! The synchronization primitives that the daemon's threads use to share
//! state.  They are std's, or loom's when the loom models run (`--cfg
//! timberwolf_loom`, tools/loom.sh), so that loom can explore every
//! interleaving of the modeled threads.

#[cfg(timberwolf_loom)]
pub(crate) use loom::sync::{Mutex, atomic::AtomicBool};
#[cfg(not(timberwolf_loom))]
pub(crate) use std::sync::{Mutex, atomic::AtomicBool};

/// Channels between threads.  These are crossbeam's, or under loom a
/// replacement built on loom's primitives.
#[cfg(timberwolf_loom)]
pub(crate) mod channel;
#[cfg(not(timberwolf_loom))]
pub(crate) mod channel {
    #[cfg(test)]
    pub(crate) use crossbeam_channel::unbounded;
    pub(crate) use crossbeam_channel::{Receiver, Sender, bounded};
}

/// Waits briefly, for a thread that has nothing to do yet.  This is a short
/// sleep, or under loom a yield that lets the model run the other threads.
pub(crate) fn idle(duration: std::time::Duration) {
    #[cfg(timberwolf_loom)]
    {
        let _ = duration;
        loom::thread::yield_now();
    }
    #[cfg(not(timberwolf_loom))]
    std::thread::sleep(duration);
}
