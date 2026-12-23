// SPDX-License-Identifier: ISC

use std::sync::atomic::{AtomicU8, Ordering};

use libc::c_char;

pub(crate) struct StaticText<const N: usize>([AtomicU8; N]);

impl<const N: usize> StaticText<N> {
    pub(crate) const fn new() -> Self {
        Self([const { AtomicU8::new(0) }; N])
    }

    pub(crate) fn set(&self, text: &[u8]) -> *mut c_char {
        let (_, characters) = self.0.split_last().expect("a text has room for its null");
        let octets = text.iter().copied().chain(std::iter::repeat(0));
        for (slot, octet) in characters.iter().zip(octets) {
            slot.store(octet, Ordering::Relaxed);
        }
        self.0.as_ptr().cast_mut().cast()
    }
}
