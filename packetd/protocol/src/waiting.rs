// SPDX-License-Identifier: ISC

use std::num::NonZeroUsize;

use bytes::Bytes;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Waiting {
    paclen: NonZeroUsize,
    data: Bytes,
}

impl Waiting {
    pub(crate) fn new(paclen: NonZeroUsize, data: Bytes) -> Self {
        Self { paclen, data }
    }

    pub(crate) fn longest_piece(&self, carried: NonZeroUsize) -> NonZeroUsize {
        self.paclen.min(carried)
    }

    pub(crate) fn pieces(&self, longest: NonZeroUsize) -> usize {
        self.data.len().div_ceil(longest.get()).max(1)
    }

    pub(crate) fn next_piece(&mut self, longest: NonZeroUsize) -> Bytes {
        self.data.split_to(self.data.len().min(longest.get()))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}
