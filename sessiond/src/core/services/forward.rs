// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Forward task command types and handle.
//!
//! The [`ForwardHandle`] wraps a command channel to the forward engine
//! task.  The task itself lives in the apps crate (`apps::forward::task`)
//! where it can directly spawn outgoing forward sessions.

use tokio::sync::{mpsc, oneshot};

use crate::types::{config::ForwardRemoteConfig, message, station};

/// Channel capacity for forward commands.
pub const FORWARD_CMD_CAPACITY: usize = 64;

/// Commands sent to the forward task.
#[derive(Debug)]
pub enum ForwardCommand {
    /// Receive a message from a forward partner and store it.
    ReceiveMessage {
        msg_type: message::Type,
        from: String,
        to: String,
        at_bbs: String,
        bid: String,
        subject: String,
        body: Vec<u8>,
        attachments: Vec<(String, String, Vec<u8>)>,
        reply: oneshot::Sender<Result<message::Id, String>>,
    },
    /// Store a message this station composed, and route it onward.
    PostLocal {
        header: message::Header,
        body: String,
        reply: oneshot::Sender<Result<message::Id, String>>,
    },
    /// Confirm successful delivery of a message to a remote.
    ConfirmSent { msg_id: message::Id, remote: station::Id },
    /// Run housekeeping immediately and return result stats.
    RunHousekeeping { reply: oneshot::Sender<String> },
    /// Query the number of configured remotes.
    QueryRemoteCount { reply: oneshot::Sender<usize> },
    /// Query remote IDs and their configs.
    QueryRemotes { reply: oneshot::Sender<Vec<(station::Id, ForwardRemoteConfig)>> },
    /// Query forward queue summary (per-remote message counts).
    QueryFwdQueue { reply: oneshot::Sender<String> },
    /// Query forward queue detail for a specific BBS.
    QueryFwdQueueDetail { bbs: String, reply: oneshot::Sender<String> },
    /// Show forwarding config for a specific partner.
    FwdShow { bbs: String, reply: oneshot::Sender<String> },
    /// Query per-remote queue counts.
    QueryFwdQueueCounts { reply: oneshot::Sender<std::collections::HashMap<station::Id, usize>> },
}

/// Cloneable handle for sending commands to the forward task.
#[derive(Clone)]
pub struct ForwardHandle {
    tx: mpsc::Sender<ForwardCommand>,
}

impl ForwardHandle {
    /// Create a handle from a command channel sender.
    pub fn new(tx: mpsc::Sender<ForwardCommand>) -> Self {
        Self { tx }
    }

    /// Store a message composed at this station, and offer it to the
    /// forward partners it is addressed for.
    ///
    /// The only way to create a message here.  Creating one without
    /// offering it is what left locally composed mail sitting in the
    /// store while the forward timer found nothing to send (usrv-3gx),
    /// so the two are one operation and the task that owns the engine
    /// does both.
    pub async fn post_local(
        &self,
        header: message::Header,
        body: String,
    ) -> Result<message::Id, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::PostLocal { header, body, reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        reply_rx.await.map_err(|_| ForwardError::Gone)?.map_err(ForwardError::Rejected)
    }

    /// Receive a forwarded message from a remote station.
    #[allow(clippy::too_many_arguments)]
    pub async fn receive_message(
        &self,
        msg_type: message::Type,
        from: String,
        to: String,
        at_bbs: String,
        bid: String,
        subject: String,
        body: Vec<u8>,
        attachments: Vec<(String, String, Vec<u8>)>,
    ) -> Result<message::Id, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::ReceiveMessage {
                msg_type,
                from,
                to,
                at_bbs,
                bid,
                subject,
                body,
                attachments,
                reply: reply_tx,
            })
            .await
            .map_err(|_| ForwardError::Gone)?;
        reply_rx.await.map_err(|_| ForwardError::Gone)?.map_err(ForwardError::Rejected)
    }

    /// Confirm successful delivery of a message to a remote.
    pub async fn confirm_sent(
        &self,
        msg_id: message::Id,
        remote: station::Id,
    ) -> Result<(), ForwardError> {
        self.tx
            .send(ForwardCommand::ConfirmSent { msg_id, remote })
            .await
            .map_err(|_| ForwardError::Gone)
    }

    /// Run housekeeping and return result string.
    pub async fn run_housekeeping(&self) -> Result<String, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::RunHousekeeping { reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        reply_rx.await.map_err(|_| ForwardError::Gone)
    }

    /// Query the number of configured remotes.
    pub async fn remote_count(&self) -> Result<usize, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::QueryRemoteCount { reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        reply_rx.await.map_err(|_| ForwardError::Gone)
    }

    /// Query all remote IDs and their configs.
    pub async fn remotes(&self) -> Result<Vec<(station::Id, ForwardRemoteConfig)>, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::QueryRemotes { reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        reply_rx.await.map_err(|_| ForwardError::Gone)
    }

    /// Query forward queue summary.
    pub async fn fwd_queue(&self) -> Result<String, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::QueryFwdQueue { reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        reply_rx.await.map_err(|_| ForwardError::Gone)
    }

    /// Query forward queue detail for a specific BBS.
    pub async fn fwd_queue_detail(&self, bbs: &str) -> Result<String, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::QueryFwdQueueDetail { bbs: bbs.to_string(), reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        reply_rx.await.map_err(|_| ForwardError::Gone)
    }

    /// Show forwarding config for a specific partner.
    pub async fn fwd_show(&self, bbs: &str) -> Result<String, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::FwdShow { bbs: bbs.to_string(), reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        reply_rx.await.map_err(|_| ForwardError::Gone)
    }

    /// Query per-remote queue counts.
    pub async fn fwd_queue_counts(
        &self,
    ) -> Result<std::collections::HashMap<station::Id, usize>, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::QueryFwdQueueCounts { reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        reply_rx.await.map_err(|_| ForwardError::Gone)
    }
}

/// The forward task is no longer running.
///
/// Returned when the command channel to the forward task is closed,
/// either because the task panicked or was shut down. For
/// [`ForwardHandle::receive_message`], the [`Rejected`](ForwardError::Rejected)
/// variant holds the application-level reason from the task.
#[derive(Debug, Clone)]
pub enum ForwardError {
    /// The forward task has shut down and is unreachable.
    Gone,
    /// The task rejected the operation (e.g. duplicate BID).
    Rejected(String),
}

impl std::fmt::Display for ForwardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Gone => f.write_str("forward task gone"),
            Self::Rejected(reason) => write!(f, "forward: {reason}"),
        }
    }
}

impl std::error::Error for ForwardError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dropped_channel_produces_forward_gone() {
        let (tx, rx) = mpsc::channel(1);
        let handle = ForwardHandle::new(tx);
        drop(rx);
        let err = handle.remote_count().await.unwrap_err();
        assert!(matches!(err, ForwardError::Gone), "expected ForwardError::Gone, got: {err:?}");
    }

    #[tokio::test]
    async fn forward_error_display() {
        assert_eq!(ForwardError::Gone.to_string(), "forward task gone");
        assert_eq!(
            ForwardError::Rejected("duplicate BID".into()).to_string(),
            "forward: duplicate BID"
        );
    }
}
