// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! SSH transport handle for the TTY layer.
//!
//! [`SshNetworkHandle`] implements [`tty::NetworkHandle`](crate::apps::tty::NetworkHandle),
//! writing echo and output bytes back to the SSH channel.  The TTY
//! task handles all line editing, echo policy, and mode switching;
//! the network handle is just a byte sink.

use russh::server::Handle as SshHandle;
use russh::{ChannelId, CryptoVec};

use crate::apps::tty;

/// TTY network handle for SSH connections.
///
/// Wraps a russh [`SshHandle`] and [`ChannelId`] to deliver TTY
/// output (echo, writes) to the SSH client.
pub struct SshNetworkHandle {
    ssh_handle: SshHandle,
    channel: ChannelId,
}

impl SshNetworkHandle {
    pub fn new(ssh_handle: SshHandle, channel: ChannelId) -> Self {
        Self { ssh_handle, channel }
    }
}

impl tty::NetworkHandle for SshNetworkHandle {
    async fn write(&mut self, data: &[u8]) {
        if let Err(e) = self.ssh_handle.data(self.channel, CryptoVec::from_slice(data)).await {
            log::debug!("SSH channel write failed: {e:?}");
        }
    }

    async fn flush(&mut self) {
        // SSH channels are not buffered at our level.
    }

    fn set_raw(&mut self, _raw: bool) {
        // SSH doesn't need transport-level mode switching.
        // The TTY handles echo suppression internally.
    }
}
