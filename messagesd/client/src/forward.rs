// SPDX-License-Identifier: ISC

//! Forward task command types and handle.
//!
//! The [`Handle`] wraps a command channel to the forward task.  The
//! task itself is in messagesd (`messagesd::forward`).

pub mod abtp;
mod bridge;
pub mod session;

pub(crate) use bridge::spawn;

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;

use tokio::sync::{mpsc, oneshot};

use urf::circuit;
use urf::circuit::{Loss, Received, Reset};
use urf::station;
use urf::store::StoreError;
use urf_config::ForwardRemoteConfig;
use urf_forward::fbb::proposal::Disposition;
use urf_forward::fbb::proposal::Proposal;
use urf_forward::fbb::sid::Offer;
use urf_forward::session::TxEntry;
use urf_mail::Delivery;
use urf_mail::message;

use crate::fwd_history::Outcome;

#[derive(Debug, thiserror::Error)]
pub enum Rejection {
    #[error("rejected by filter")]
    Filtered,
    #[error("duplicate BID: {0}")]
    DuplicateBid(message::Bid),
    #[error("the station has no gateway to Internet mail")]
    NoGateway,
    #[error("{0}")]
    Store(crate::Error),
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

impl From<crate::Error> for Rejection {
    fn from(e: crate::Error) -> Self {
        match e {
            crate::Error::DuplicateBid(bid) => Self::DuplicateBid(bid),
            other => Self::Store(other),
        }
    }
}

impl From<StoreError> for Rejection {
    fn from(e: StoreError) -> Self {
        Self::Store(e.into())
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

pub type Reply<T> = oneshot::Sender<Result<T, crate::Error>>;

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
        reply: Reply<Vec<Disposition>>,
    },
    /// Route every message that has not yet been considered.
    RoutePending {
        reply: Reply<usize>,
    },
    /// Confirm successful delivery of a message to a remote.
    ConfirmSent {
        msg_id: message::Id,
        remote: station::Id,
        reply: Reply<()>,
    },
    /// Run housekeeping immediately and return result stats.
    RunHousekeeping {
        reply: Reply<HousekeepingResult>,
    },
    Partners {
        reply: Reply<Vec<(station::Id, Partner)>>,
    },
    Partner {
        remote: station::Id,
        reply: Reply<Option<Partner>>,
    },
    TxQueue {
        remote: station::Id,
        reply: Reply<Vec<TxEntry>>,
    },
    Reached {
        remote: station::Id,
        reply: Reply<()>,
    },
    SessionEnded {
        remote: station::Id,
        destinations: Vec<message::At>,
        outcome: Outcome,
        reply: Reply<()>,
    },
    Offer {
        remote: station::Id,
        reply: Reply<Option<Offer>>,
    },
    ForwardNow {
        remote: station::Id,
        reply: Reply<Called>,
    },
    RunQueue {
        remote: station::Id,
        reply: Reply<()>,
    },
    PlaceCalls {
        reply: Reply<mpsc::Receiver<Call>>,
    },
    QueueFor {
        remote: station::Id,
        msg_ids: Vec<message::Id>,
        reply: Reply<Queuing>,
    },
    Reroute {
        reply: Reply<usize>,
    },
    StopForwarding {
        reply: Reply<()>,
    },
}

#[derive(Debug)]
pub struct Call {
    pub remote: station::Id,
    pub reply: Reply<Called>,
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

    async fn ask<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<T>) -> Command,
    ) -> Result<T, Error> {
        let (reply, answer) = oneshot::channel();
        self.tx.send(command(reply)).await.map_err(|_| Error::Gone)?;
        answer.await.map_err(|_| Error::Gone)
    }

    /// Tell the task that a message was put in the store, so that it
    /// routes every message it has not yet considered.  Returns how many
    /// it considered.
    ///
    /// Anything that writes a message calls this, and does not have to
    /// know how routing works or whether it succeeded.  Forgetting the
    /// call only delays the message until the next tick: stationd also
    /// asks on its own timer, and the store records whether each message
    /// has been considered, so one stored while the daemon was down is
    /// picked up when it comes back.
    pub async fn route_pending(&self) -> Result<usize, Error> {
        Ok(self.ask(|reply| Command::RoutePending { reply }).await??)
    }

    /// Receive a forwarded message from a remote station.
    pub async fn receive_message(&self, delivery: Delivery) -> Result<message::Id, Error> {
        self.ask(|reply| Command::ReceiveMessage { delivery, reply })
            .await?
            .map_err(Error::Rejected)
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
        Ok(self.ask(|reply| Command::Dispositions { proposals, reply }).await??)
    }

    /// Confirm successful delivery of a message to a remote.
    pub async fn confirm_sent(
        &self,
        msg_id: message::Id,
        remote: station::Id,
    ) -> Result<(), Error> {
        Ok(self.ask(|reply| Command::ConfirmSent { msg_id, remote, reply }).await??)
    }

    /// Run housekeeping and return its counts.
    pub async fn run_housekeeping(&self) -> Result<HousekeepingResult, Error> {
        Ok(self.ask(|reply| Command::RunHousekeeping { reply }).await??)
    }

    pub async fn partners(&self) -> Result<Vec<(station::Id, Partner)>, Error> {
        Ok(self.ask(|reply| Command::Partners { reply }).await??)
    }

    pub async fn partner(&self, remote: &station::Id) -> Result<Option<Partner>, Error> {
        Ok(self.ask(|reply| Command::Partner { remote: *remote, reply }).await??)
    }

    pub async fn tx_queue(&self, remote: &station::Id) -> Result<Vec<TxEntry>, Error> {
        Ok(self.ask(|reply| Command::TxQueue { remote: *remote, reply }).await??)
    }

    pub async fn reached(&self, remote: &station::Id) -> Result<(), Error> {
        Ok(self.ask(|reply| Command::Reached { remote: *remote, reply }).await??)
    }

    pub async fn session_ended(
        &self,
        remote: &station::Id,
        destinations: Vec<message::At>,
        outcome: Outcome,
    ) -> Result<(), Error> {
        let remote = *remote;
        Ok(self
            .ask(|reply| Command::SessionEnded { remote, destinations, outcome, reply })
            .await??)
    }

    pub async fn offer(&self, remote: &station::Id) -> Result<Option<Offer>, Error> {
        Ok(self.ask(|reply| Command::Offer { remote: *remote, reply }).await??)
    }

    pub async fn forward_now(&self, remote: &station::Id) -> Result<Called, Error> {
        Ok(self.ask(|reply| Command::ForwardNow { remote: *remote, reply }).await??)
    }

    pub async fn run_queue(&self, remote: &station::Id) -> Result<(), Error> {
        Ok(self.ask(|reply| Command::RunQueue { remote: *remote, reply }).await??)
    }

    pub async fn place_calls(&self) -> Result<mpsc::Receiver<Call>, Error> {
        Ok(self.ask(|reply| Command::PlaceCalls { reply }).await??)
    }

    pub async fn queue_for(
        &self,
        remote: &station::Id,
        msg_ids: Vec<message::Id>,
    ) -> Result<Queuing, Error> {
        Ok(self.ask(|reply| Command::QueueFor { remote: *remote, msg_ids, reply }).await??)
    }

    pub async fn reroute(&self) -> Result<usize, Error> {
        Ok(self.ask(|reply| Command::Reroute { reply }).await??)
    }

    pub async fn stop_forwarding(&self) -> Result<(), Error> {
        Ok(self.ask(|reply| Command::StopForwarding { reply }).await??)
    }

    pub async fn is_partner(&self, remote: &station::Id) -> Result<bool, Error> {
        Ok(self.offer(remote).await?.is_some())
    }
}

/// Why a request to the forward task failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The command channel is closed, because the task panicked or was
    /// shut down.
    #[error("forward task gone")]
    Gone,
    /// The task rejected the operation (e.g. duplicate BID).
    #[error("forward: {0}")]
    Rejected(Rejection),
    #[error("forward: {0}")]
    Store(#[from] crate::Error),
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
        let mut outcome = Some(outcome);
        crate::test_util::recording_forward(None, move |_| outcome.take().expect("asked once")).0
    }

    fn delivery() -> Delivery {
        Delivery {
            msg_type: message::Type::Personal,
            from: "N7LEM".into(),
            dst: urf_mail::message::testing::station("VK2DOT", ""),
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
        let failed = answering(Err(Rejection::Store(crate::test_util::no_reply())));
        assert_eq!(
            failed.store(delivery(), &vk2dot).await.unwrap_err().to_string(),
            "forward: messagesd: no reply within 30s"
        );
    }

    #[test]
    fn what_a_circuit_says_is_data_nothing_or_the_reason_it_is_gone() {
        use urf::circuit::{Close, Loss, Received, Reset, ResetReason};
        let reset = Reset { reason: ResetReason::Remote, detail: "SABM".to_owned() };
        let loss = Loss::Reassembly;
        let data = bytes::Bytes::from_static(b"FF\r");
        assert_eq!(Gone::heard(Ok(Received::Data(data.clone()))), Ok(Some(data)));
        assert_eq!(
            Gone::heard(Ok(Received::Terminal(urf::circuit::Terminal::Binary(false)))),
            Ok(None)
        );
        assert_eq!(Gone::heard(Ok(Received::Reset(reset.clone()))), Err(Gone::Reset(reset)));
        assert_eq!(Gone::heard(Ok(Received::Lost(loss))), Err(Gone::Lost(loss)));
        assert_eq!(Gone::heard(Ok(Received::Closed(Close::normal()))), Err(Gone::HungUp));
        assert_eq!(Gone::heard(Err(urf::circuit::Error::Disconnected)), Err(Gone::HungUp));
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
            Error::Rejected(Rejection::DuplicateBid(urf_mail::message::Bid::new("X").unwrap()))
                .to_string(),
            "forward: duplicate BID: X"
        );
    }
}
