// SPDX-License-Identifier: ISC

//! Forward task command types and handle.
//!
//! The [`ForwardHandle`] wraps a command channel to the forward engine
//! task.  The task itself lives in the apps crate (`apps::forward::task`)
//! where it can directly spawn outgoing forward sessions.

use tokio::sync::{mpsc, oneshot};

use crate::mail::Delivery;
use crate::mail::HousekeepingResult;
use crate::mail::Rejection;
use crate::mail::engine::Partner;
use crate::mail::fbb::proposal::Disposition;
use crate::mail::fbb::proposal::Proposal;
use crate::mail::fbb::sid::Offer;
use crate::mail::session::TxEntry;
use crate::types::fwd_history::Outcome;
use urf::store::StoreError;
use urf::types::message;
use urf::types::station;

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
        destinations: Vec<message::At>,
        outcome: Outcome,
        reply: oneshot::Sender<()>,
    },
    Offer {
        remote: station::Id,
        reply: oneshot::Sender<Option<Offer>>,
    },
    ForwardNow {
        remote: station::Id,
        reply: oneshot::Sender<Called>,
    },
    QueueFor {
        remote: station::Id,
        msg_ids: Vec<message::Id>,
        reply: oneshot::Sender<Result<Queuing, StoreError>>,
    },
    Reroute {
        reply: oneshot::Sender<Result<usize, StoreError>>,
    },
    IsPartner {
        remote: station::Id,
        reply: oneshot::Sender<bool>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Called {
    Started,
    AlreadyForwarding,
    NotAPartner,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Queuing {
    NotAPartner,
    Queued(Vec<Queued>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Queued {
    Queued(message::Id),
    NotFound(message::Id),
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
        destinations: Vec<message::At>,
        outcome: Outcome,
    ) -> Result<(), ForwardError> {
        let (reply, completed) = oneshot::channel();
        self.tx
            .send(ForwardCommand::SessionEnded {
                remote: remote.clone(),
                destinations,
                outcome,
                reply,
            })
            .await
            .map_err(|_| ForwardError::Gone)?;
        completed.await.map_err(|_| ForwardError::Gone)
    }

    pub(crate) async fn offer(&self, remote: &station::Id) -> Result<Option<Offer>, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::Offer { remote: remote.clone(), reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        reply_rx.await.map_err(|_| ForwardError::Gone)
    }

    pub(crate) async fn forward_now(&self, remote: &station::Id) -> Result<Called, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::ForwardNow { remote: remote.clone(), reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        reply_rx.await.map_err(|_| ForwardError::Gone)
    }

    pub(crate) async fn queue_for(
        &self,
        remote: &station::Id,
        msg_ids: Vec<message::Id>,
    ) -> Result<Queuing, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::QueueFor { remote: remote.clone(), msg_ids, reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        Ok(reply_rx.await.map_err(|_| ForwardError::Gone)??)
    }

    pub(crate) async fn reroute(&self) -> Result<usize, ForwardError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ForwardCommand::Reroute { reply: reply_tx })
            .await
            .map_err(|_| ForwardError::Gone)?;
        Ok(reply_rx.await.map_err(|_| ForwardError::Gone)??)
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
#[derive(Debug, thiserror::Error)]
pub(crate) enum ForwardError {
    /// The forward task has shut down and is unreachable.
    #[error("forward task gone")]
    Gone,
    /// The task rejected the operation (e.g. duplicate BID).
    #[error("forward: {0}")]
    Rejected(Rejection),
    #[error("forward: {0}")]
    Store(#[from] StoreError),
}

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
            ForwardError::Rejected(Rejection::DuplicateBid(
                urf::types::message::Bid::new("X").unwrap()
            ))
            .to_string(),
            "forward: duplicate BID: X"
        );
    }
}
