// SPDX-License-Identifier: ISC

//! Forward task command types and handle.
//!
//! The [`Handle`] wraps a command channel to the forward engine
//! task.  The task itself lives in the apps crate (`apps::forward::task`)
//! where it can directly spawn outgoing forward sessions.

pub mod abtp;
pub mod session;

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;

use tokio::sync::{mpsc, oneshot};

use crate::circuit;
use crate::circuit::Loss;
use crate::circuit::Received;
use crate::circuit::Reset;
use crate::config::ForwardRemoteConfig;
use crate::mail::Delivery;
use crate::mail::fbb::proposal::Disposition;
use crate::mail::fbb::proposal::Proposal;
use crate::mail::fbb::sid::Offer;
use crate::mail::session::TxEntry;
use crate::store::StoreError;
use crate::types::fwd_history::Outcome;
use crate::types::message;
use crate::types::station;

#[derive(Debug, thiserror::Error)]
pub enum Rejection {
    #[error("rejected by filter")]
    Filtered,
    #[error("duplicate BID: {0}")]
    DuplicateBid(message::Bid),
    #[error("{0}")]
    Store(StoreError),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Gone {
    #[error("no answer in {}s", .0.as_secs())]
    Silent(Duration),
    #[error("link reset {0}")]
    Reset(Reset),
    #[error("data lost ({0})")]
    Lost(Loss),
    #[error("the partner hung up")]
    HungUp,
    #[error("{0}")]
    Malformed(String),
}

impl Gone {
    pub fn heard(received: Result<Received, circuit::Error>) -> Result<Option<Bytes>, Self> {
        match received {
            Ok(Received::Data(data)) => Ok(Some(data)),
            Ok(Received::Terminal(_)) => Ok(None),
            Ok(Received::Reset(reset)) => Err(Self::Reset(reset)),
            Ok(Received::Lost(loss)) => Err(Self::Lost(loss)),
            Ok(Received::Closed(_)) | Err(_) => Err(Self::HungUp),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Partner {
    pub config: Arc<ForwardRemoteConfig>,
    pub queued: usize,
}

impl From<StoreError> for Rejection {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::DuplicateBid(bid) => Self::DuplicateBid(bid),
            other => Self::Store(other),
        }
    }
}

/// Results of a housekeeping run.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct HousekeepingResult {
    pub expired: usize,
    pub purged: usize,
    pub bids_removed: usize,
    pub old_logs_deleted: usize,
    pub non_delivery_reports: usize,
}

impl std::fmt::Display for HousekeepingResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "expired={}, purged={}, bids_removed={}, logs_deleted={}, ndr={}",
            self.expired,
            self.purged,
            self.bids_removed,
            self.old_logs_deleted,
            self.non_delivery_reports,
        )
    }
}

/// Channel capacity for forward commands.
pub const FORWARD_CMD_CAPACITY: usize = 64;

/// Commands sent to the forward task.
#[derive(Debug)]
pub enum Command {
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
pub enum Called {
    Started,
    AlreadyForwarding,
    NotAPartner,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Queuing {
    NotAPartner,
    Queued(Vec<Queued>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Queued {
    Queued(message::Id),
    NotFound(message::Id),
}

/// Cloneable handle for sending commands to the forward task.
#[derive(Clone)]
pub struct Handle {
    tx: mpsc::Sender<Command>,
}

impl Handle {
    /// Create a handle from a command channel sender.
    pub fn new(tx: mpsc::Sender<Command>) -> Self {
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
    pub async fn route_pending(&self) -> Result<usize, Error> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx.send(Command::RoutePending { reply: reply_tx }).await.map_err(|_| Error::Gone)?;
        reply_rx.await.map_err(|_| Error::Gone)
    }

    /// Receive a forwarded message from a remote station.
    pub async fn receive_message(&self, delivery: Delivery) -> Result<message::Id, Error> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(Command::ReceiveMessage { delivery, reply: reply_tx })
            .await
            .map_err(|_| Error::Gone)?;
        reply_rx.await.map_err(|_| Error::Gone)?.map_err(Error::Rejected)
    }

    pub async fn store(&self, delivery: Delivery, remote: &station::Id) -> Result<(), Error> {
        let (from, dst) = (delivery.from.clone(), delivery.dst.clone());
        match self.receive_message(delivery).await {
            Ok(msg_id) => {
                log::info!("Forward[{remote}]: stored message #{msg_id} from {from} to {dst}");
                Ok(())
            }
            Err(Error::Rejected(refusal @ (Rejection::Filtered | Rejection::DuplicateBid(_)))) => {
                log::info!("Forward[{remote}]: store refused: {refusal}");
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// Decide which of a partner's proposals to accept: a known BID
    /// is declined.
    pub async fn dispositions(&self, proposals: Vec<Proposal>) -> Result<Vec<Disposition>, Error> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(Command::Dispositions { proposals, reply: reply_tx })
            .await
            .map_err(|_| Error::Gone)?;
        reply_rx.await.map_err(|_| Error::Gone)
    }

    /// Confirm successful delivery of a message to a remote.
    pub async fn confirm_sent(
        &self,
        msg_id: message::Id,
        remote: station::Id,
    ) -> Result<(), Error> {
        self.tx.send(Command::ConfirmSent { msg_id, remote }).await.map_err(|_| Error::Gone)
    }

    /// Run housekeeping and return result string.
    pub async fn run_housekeeping(&self) -> Result<HousekeepingResult, Error> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(Command::RunHousekeeping { reply: reply_tx })
            .await
            .map_err(|_| Error::Gone)?;
        reply_rx.await.map_err(|_| Error::Gone)
    }

    pub async fn partners(&self) -> Result<Vec<(station::Id, Partner)>, Error> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx.send(Command::Partners { reply: reply_tx }).await.map_err(|_| Error::Gone)?;
        Ok(reply_rx.await.map_err(|_| Error::Gone)??)
    }

    pub async fn partner(&self, remote: &station::Id) -> Result<Option<Partner>, Error> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(Command::Partner { remote: *remote, reply: reply_tx })
            .await
            .map_err(|_| Error::Gone)?;
        Ok(reply_rx.await.map_err(|_| Error::Gone)??)
    }

    pub async fn tx_queue(&self, remote: &station::Id) -> Result<Vec<TxEntry>, Error> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(Command::TxQueue { remote: *remote, reply: reply_tx })
            .await
            .map_err(|_| Error::Gone)?;
        Ok(reply_rx.await.map_err(|_| Error::Gone)??)
    }

    pub async fn reached(&self, remote: &station::Id) -> Result<(), Error> {
        self.tx.send(Command::Reached { remote: *remote }).await.map_err(|_| Error::Gone)
    }

    pub async fn session_ended(
        &self,
        remote: &station::Id,
        destinations: Vec<message::At>,
        outcome: Outcome,
    ) -> Result<(), Error> {
        let (reply, completed) = oneshot::channel();
        self.tx
            .send(Command::SessionEnded { remote: *remote, destinations, outcome, reply })
            .await
            .map_err(|_| Error::Gone)?;
        completed.await.map_err(|_| Error::Gone)
    }

    pub async fn offer(&self, remote: &station::Id) -> Result<Option<Offer>, Error> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(Command::Offer { remote: *remote, reply: reply_tx })
            .await
            .map_err(|_| Error::Gone)?;
        reply_rx.await.map_err(|_| Error::Gone)
    }

    pub async fn forward_now(&self, remote: &station::Id) -> Result<Called, Error> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(Command::ForwardNow { remote: *remote, reply: reply_tx })
            .await
            .map_err(|_| Error::Gone)?;
        reply_rx.await.map_err(|_| Error::Gone)
    }

    pub async fn queue_for(
        &self,
        remote: &station::Id,
        msg_ids: Vec<message::Id>,
    ) -> Result<Queuing, Error> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(Command::QueueFor { remote: *remote, msg_ids, reply: reply_tx })
            .await
            .map_err(|_| Error::Gone)?;
        Ok(reply_rx.await.map_err(|_| Error::Gone)??)
    }

    pub async fn reroute(&self) -> Result<usize, Error> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx.send(Command::Reroute { reply: reply_tx }).await.map_err(|_| Error::Gone)?;
        Ok(reply_rx.await.map_err(|_| Error::Gone)??)
    }

    pub async fn is_partner(&self, remote: &station::Id) -> Result<bool, Error> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(Command::IsPartner { remote: *remote, reply: reply_tx })
            .await
            .map_err(|_| Error::Gone)?;
        reply_rx.await.map_err(|_| Error::Gone)
    }
}

/// The forward task is no longer running.
///
/// Returned when the command channel to the forward task is closed,
/// either because the task panicked or was shut down. For
/// [`Handle::receive_message`], the [`Rejected`](Error::Rejected)
/// variant holds the application-level reason from the task.
#[derive(Debug, thiserror::Error)]
pub enum Error {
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
        let handle = Handle::new(tx);
        drop(rx);
        let err = handle.partners().await.unwrap_err();
        assert!(matches!(err, Error::Gone), "expected Error::Gone, got: {err:?}");
    }

    fn answering(outcome: Result<message::Id, Rejection>) -> Handle {
        let (tx, mut rx) = mpsc::channel(1);
        tokio::spawn(async move {
            if let Some(Command::ReceiveMessage { reply, .. }) = rx.recv().await {
                let _ = reply.send(outcome);
            }
        });
        Handle::new(tx)
    }

    fn delivery() -> Delivery {
        Delivery {
            msg_type: message::Type::Personal,
            from: "N7LEM".into(),
            dst: crate::test_util::station("VK2DOT", ""),
            bid: message::Bid::new("BID456"),
            subject: "Hi".into(),
            body: bytes::Bytes::from_static(b"body"),
            attachments: Vec::new(),
        }
    }

    #[tokio::test]
    async fn a_message_kept_known_or_refused_by_the_filters_is_settled_and_a_failed_store_is_not() {
        let vk2dot = station::Id::parse("VK2DOT").unwrap();
        let duplicate = Rejection::DuplicateBid(message::Bid::new("BID456").unwrap());
        for outcome in [Ok(message::Id(2)), Err(duplicate), Err(Rejection::Filtered)] {
            assert_eq!(answering(outcome).store(delivery(), &vk2dot).await.ok(), Some(()));
        }
        let failed = answering(Err(Rejection::Store(StoreError::Gone)));
        assert_eq!(
            failed.store(delivery(), &vk2dot).await.unwrap_err().to_string(),
            "forward: the store's thread is gone"
        );
    }

    #[test]
    fn what_a_circuit_says_is_data_nothing_or_the_reason_it_is_gone() {
        use crate::circuit::{Close, Loss, LossReason, Received, Reset, ResetReason};
        let reset = Reset { reason: ResetReason::Remote, detail: "SABM".to_owned() };
        let loss = Loss { reason: LossReason::Reassembly, detail: "gap".to_owned() };
        let data = bytes::Bytes::from_static(b"FF\r");
        assert_eq!(Gone::heard(Ok(Received::Data(data.clone()))), Ok(Some(data)));
        assert_eq!(
            Gone::heard(Ok(Received::Terminal(crate::circuit::Terminal::Binary(false)))),
            Ok(None)
        );
        assert_eq!(Gone::heard(Ok(Received::Reset(reset.clone()))), Err(Gone::Reset(reset)));
        assert_eq!(Gone::heard(Ok(Received::Lost(loss.clone()))), Err(Gone::Lost(loss)));
        assert_eq!(Gone::heard(Ok(Received::Closed(Close::normal()))), Err(Gone::HungUp));
        assert_eq!(Gone::heard(Err(crate::circuit::Error::Disconnected)), Err(Gone::HungUp));
    }

    #[test]
    fn why_a_partner_is_gone_reads_as_a_reason() {
        assert_eq!(Gone::Silent(Duration::from_secs(300)).to_string(), "no answer in 300s");
        assert_eq!(Gone::HungUp.to_string(), "the partner hung up");
    }

    #[tokio::test]
    async fn forward_error_display() {
        assert_eq!(Error::Gone.to_string(), "forward task gone");
        assert_eq!(
            Error::Rejected(Rejection::DuplicateBid(crate::types::message::Bid::new("X").unwrap()))
                .to_string(),
            "forward: duplicate BID: X"
        );
    }
}
