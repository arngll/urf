// SPDX-License-Identifier: MIT

//! Forward task command types and handle.
//!
//! The [`ForwardHandle`] wraps a command channel to the forward engine
//! task.  The task itself lives in the apps crate (`apps::forward::task`)
//! where it can directly spawn outgoing forward sessions.

use tokio::sync::{mpsc, oneshot};

use crate::mail::engine::Partner;
use crate::mail::fbb::proposal::{Disposition, Proposal};
use crate::mail::fbb::sid::Offer;
use crate::mail::session::TxEntry;
use crate::mail::{Delivery, HousekeepingResult, Rejection};
use crate::store::StoreError;
use crate::types::fwd_history::Outcome;
use crate::types::{message, station};

/// Channel capacity for forward commands.
pub(crate) const FORWARD_CMD_CAPACITY: usize = 64;

/// Commands sent to the forward task.
#[derive(Debug)]
pub(crate) enum ForwardCommand {
    /// Receive a message from a forward partner and store it.
    ReceiveMessage {
        delivery: Delivery,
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
        reply: oneshot::Sender<HousekeepingResult>,
    },
    Partners {
        reply: oneshot::Sender<Result<Vec<(station::Id, Partner)>, StoreError>>,
    },
    Partner {
        remote: station::Id,
        reply: oneshot::Sender<Result<Option<Partner>, StoreError>>,
    },
    TxQueue {
        remote: station::Id,
        reply: oneshot::Sender<Result<Vec<TxEntry>, StoreError>>,
    },
    Reached {
        remote: station::Id,
    },
    SessionEnded {
        remote: station::Id,
        destinations: Vec<String>,
        outcome: Outcome,
    },
    Offer {
        remote: station::Id,
        reply: oneshot::Sender<Option<Offer>>,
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
    pub(crate) fn new(tx: mpsc::Sender<ForwardCommand>) -> Self {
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
    pub(crate) async fn route_pending(&self) -> Result<usize, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::RoutePending { reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        reply_rx.await.map_err(|_| ForwardError::Gone)
    }

    /// Receive a forwarded message from a remote station.
    pub(crate) async fn receive_message(
        &self,
        delivery: Delivery,
    ) -> Result<message::Id, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::ReceiveMessage { delivery, reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        reply_rx.await.map_err(|_| ForwardError::Gone)?.map_err(ForwardError::Rejected)
    }

    /// Decide which of a partner's proposals to accept: a known BID
    /// is declined.
    pub(crate) async fn dispositions(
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
    pub(crate) async fn confirm_sent(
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
    pub(crate) async fn run_housekeeping(&self) -> Result<HousekeepingResult, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::RunHousekeeping { reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        reply_rx.await.map_err(|_| ForwardError::Gone)
    }

    pub(crate) async fn partners(&self) -> Result<Vec<(station::Id, Partner)>, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::Partners { reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        Ok(reply_rx.await.map_err(|_| ForwardError::Gone)??)
    }

    pub(crate) async fn partner(
        &self,
        remote: &station::Id,
    ) -> Result<Option<Partner>, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::Partner { remote: remote.clone(), reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        Ok(reply_rx.await.map_err(|_| ForwardError::Gone)??)
    }

    pub(crate) async fn tx_queue(
        &self,
        remote: &station::Id,
    ) -> Result<Vec<TxEntry>, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::TxQueue { remote: remote.clone(), reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        Ok(reply_rx.await.map_err(|_| ForwardError::Gone)??)
    }

    pub(crate) async fn reached(&self, remote: &station::Id) -> Result<(), ForwardError> {
        self.tx
            .send(ForwardCommand::Reached { remote: remote.clone() })
            .await
            .map_err(|_| ForwardError::Gone)
    }

    pub(crate) async fn session_ended(
        &self,
        remote: &station::Id,
        destinations: Vec<String>,
        outcome: Outcome,
    ) -> Result<(), ForwardError> {
        self.tx
            .send(ForwardCommand::SessionEnded { remote: remote.clone(), destinations, outcome })
            .await
            .map_err(|_| ForwardError::Gone)
    }

    pub(crate) async fn offer(&self, remote: &station::Id) -> Result<Option<Offer>, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::Offer { remote: remote.clone(), reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        reply_rx.await.map_err(|_| ForwardError::Gone)
    }

    pub(crate) async fn is_partner(&self, remote: &station::Id) -> Result<bool, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::IsPartner { remote: remote.clone(), reply: reply_tx })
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
#[derive(Debug)]
pub(crate) enum ForwardError {
    /// The forward task has shut down and is unreachable.
    Gone,
    /// The task rejected the operation (e.g. duplicate BID).
    Rejected(Rejection),
    Store(StoreError),
}

impl From<StoreError> for ForwardError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}

impl std::fmt::Display for ForwardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Gone => f.write_str("forward task gone"),
            Self::Rejected(reason) => write!(f, "forward: {reason}"),
            Self::Store(e) => write!(f, "forward: {e}"),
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
        let err = handle.partners().await.unwrap_err();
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
