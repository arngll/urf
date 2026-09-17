// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Forward task command types and handle.
//!
//! The [`ForwardHandle`] wraps a command channel to the forward engine
//! task.  The task itself lives in the apps crate (`apps::forward::task`)
//! where it can directly spawn outgoing forward sessions.

use tokio::sync::{mpsc, oneshot};

use crate::mail::Rejection;
use crate::mail::fbb::proposal::{Disposition, Proposal};
use crate::mail::fbb::sid::SidFlags;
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
        reply: oneshot::Sender<Result<message::Id, Rejection>>,
    },
    /// Decide which of a partner's proposals to accept.
    Dispositions {
        proposals: Vec<Proposal>,
        reply: oneshot::Sender<Vec<Disposition>>,
    },
    /// Look at every message the engine has not yet considered, and
    /// route it.
    RoutePending {
        reply: oneshot::Sender<usize>,
    },
    /// Confirm successful delivery of a message to a remote.
    ConfirmSent {
        msg_id: message::Id,
        remote: station::Id,
    },
    /// Run housekeeping immediately and return result stats.
    RunHousekeeping {
        reply: oneshot::Sender<String>,
    },
    /// Query the number of configured remotes.
    QueryRemoteCount {
        reply: oneshot::Sender<usize>,
    },
    /// Query remote IDs and their configs.
    QueryRemotes {
        reply: oneshot::Sender<Vec<(station::Id, ForwardRemoteConfig)>>,
    },
    /// Query forward queue summary (per-remote message counts).
    QueryFwdQueue {
        reply: oneshot::Sender<String>,
    },
    /// Query forward queue detail for a specific BBS.
    QueryFwdQueueDetail {
        bbs: String,
        reply: oneshot::Sender<String>,
    },
    /// Show forwarding config for a specific partner.
    FwdShow {
        bbs: String,
        reply: oneshot::Sender<String>,
    },
    /// Query per-remote queue counts.
    QueryFwdQueueCounts {
        reply: oneshot::Sender<std::collections::HashMap<station::Id, usize>>,
    },
    Reached {
        remote: station::Id,
    },
    Offer {
        remote: station::Id,
        reply: oneshot::Sender<Option<SidFlags>>,
    },
    IsPartner {
        remote: station::Id,
        reply: oneshot::Sender<bool>,
    },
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

    /// Ring the doorbell: something was put in the store, so look at
    /// what has not been routed yet.  Answers with how many it
    /// considered.
    ///
    /// Anything that writes a message rings this, and none of them has
    /// to know how routing works or whether it succeeded.  Forgetting
    /// to ring costs the delay until the next tick, never the message:
    /// the task scans on its own timer too, and a message records
    /// whether it has been considered, so one stored while the daemon
    /// was down or dying is picked up when it comes back (usrv-3gx).
    pub async fn route_pending(&self) -> Result<usize, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::RoutePending { reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        reply_rx.await.map_err(|_| ForwardError::Gone)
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

    /// Decide which of a partner's proposals to accept: a known BID
    /// is declined.
    pub async fn dispositions(
        &self,
        proposals: Vec<Proposal>,
    ) -> Result<Vec<Disposition>, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::Dispositions { proposals, reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        reply_rx.await.map_err(|_| ForwardError::Gone)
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

    pub async fn reached(&self, remote: &station::Id) -> Result<(), ForwardError> {
        self.tx
            .send(ForwardCommand::Reached { remote: remote.clone() })
            .await
            .map_err(|_| ForwardError::Gone)
    }

    pub async fn offer(&self, remote: &station::Id) -> Result<Option<SidFlags>, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::Offer { remote: remote.clone(), reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        reply_rx.await.map_err(|_| ForwardError::Gone)
    }

    pub async fn is_partner(&self, remote: &station::Id) -> Result<bool, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::IsPartner { remote: remote.clone(), reply: reply_tx })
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
    Rejected(Rejection),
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
            ForwardError::Rejected(Rejection::DuplicateBid("X".into())).to_string(),
            "forward: duplicate BID: X"
        );
    }
}
