// SPDX-License-Identifier: ISC

//! The synchronization primitives shared state is built from: std's,
//! or loom's when the loom models run (`--cfg packetd_loom`,
//! tools/loom.sh), so that every interleaving of the threads they
//! model is explored.

#[cfg(packetd_loom)]
use loom::sync as primitive;
#[cfg(not(packetd_loom))]
use std::sync as primitive;
use std::sync::PoisonError;

pub(crate) use primitive::{
    MutexGuard,
    atomic::{AtomicBool, AtomicU64},
};
use primitive::{RwLockReadGuard, RwLockWriteGuard};

#[derive(Debug, Default)]
pub(crate) struct Mutex<T>(primitive::Mutex<T>);

impl<T> Mutex<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(primitive::Mutex::new(value))
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, T> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Debug, Default)]
pub(crate) struct RwLock<T>(primitive::RwLock<T>);

impl<T> RwLock<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(primitive::RwLock::new(value))
    }

    pub(crate) fn read(&self) -> RwLockReadGuard<'_, T> {
        self.0.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn write(&self) -> RwLockWriteGuard<'_, T> {
        self.0.write().unwrap_or_else(PoisonError::into_inner)
    }
}
