// SPDX-License-Identifier: ISC

//! The synchronization primitives that the daemon's threads use to share
//! state.  They are std's, or loom's when the loom models run (`--cfg
//! timberwolf_loom`, tools/loom.sh), so that loom can explore every
//! interleaving of the modeled threads.

#[cfg(timberwolf_loom)]
pub(crate) use loom::sync::{Mutex, MutexGuard, atomic::AtomicBool};
#[cfg(not(timberwolf_loom))]
pub(crate) use std::sync::{Mutex, MutexGuard, atomic::AtomicBool};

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
