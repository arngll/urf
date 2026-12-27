// SPDX-License-Identifier: ISC

use messagesd_client::delivery::{Accepted, Addressed, Unsent};
use messagesd_client::forward::{Called, Decision, HousekeepingResult, Partner, Queuing};
use messagesd_client::fwd_history::Outcome;
use tokio::sync::{mpsc, oneshot};
use tokio_util::task::TaskTracker;
use urf::station;
use urf_forward::fbb::proposal::Proposal;
use urf_forward::fbb::sid::Offer;
use urf_forward::session::TxEntry;
use urf_mail::Caller;
use urf_mail::Delivery;
use urf_mail::message;

use crate::delivery::Rejection;
use crate::{routing, store};

const WAITING: usize = 64;

pub(super) type Reply<T, E = store::Error> = oneshot::Sender<Result<T, E>>;

/// Commands sent to the forward task.
#[derive(Debug)]
pub(super) enum Command {
    Address {
        caller: Caller,
        kind: message::Type,
        dst: message::Destination,
        reply: Reply<Addressed, Unsent>,
    },
    Submit {
        caller: Caller,
        delivery: Delivery,
        reply: Reply<Accepted, Rejection>,
    },
    /// Receive a message from a forward partner and store it.
    ReceiveMessage {
        caller: Caller,
        delivery: Delivery,
        reply: Reply<message::Id, Rejection>,
    },
    ReceiveFromInternet {
        delivery: Delivery,
        reply: Reply<message::Id, Rejection>,
    },
    Released {
        msg_id: message::Id,
        reply: Reply<()>,
    },
    /// Decide which of a partner's proposals to accept.
    Decide {
        caller: Caller,
        proposals: Vec<Proposal>,
        reply: oneshot::Sender<Vec<Decision>>,
    },
    /// Route every message that has not yet been considered.
    RoutePending {
        reply: Reply<usize, routing::Error>,
    },
    /// Run housekeeping immediately and return result stats.
    RunHousekeeping {
        reply: oneshot::Sender<HousekeepingResult>,
    },
    Partners {
        reply: Reply<Vec<Partner>>,
    },
    Partner {
        remote: station::Id,
        request: PartnerRequest,
    },
    Reroute {
        reply: Reply<usize, routing::Error>,
    },
    StopForwarding {
        reply: oneshot::Sender<()>,
    },
    EndCalls {
        reply: oneshot::Sender<TaskTracker>,
    },
}

#[derive(Debug)]
pub(super) enum PartnerRequest {
    /// Confirm successful delivery of a message to a remote.
    ConfirmSent {
        msg_id: message::Id,
        reply: Reply<()>,
    },
    Status {
        reply: Reply<Option<Partner>>,
    },
    TxQueue {
        reply: Reply<Vec<TxEntry>>,
    },
    Reached {
        reply: oneshot::Sender<()>,
    },
    SessionEnded {
        msg_ids: Vec<message::Id>,
        outcome: Outcome,
        reply: Reply<()>,
    },
    Offer {
        reply: oneshot::Sender<Option<Offer>>,
    },
    ForwardNow {
        reply: oneshot::Sender<Called>,
    },
    RunQueue {
        reply: Reply<()>,
    },
    QueueFor {
        msg_ids: Vec<message::Id>,
        reply: Reply<Queuing>,
    },
}

/// Why a request to the forward task failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    /// The command channel is closed, because the task panicked or was
    /// shut down.
    #[error("forward task gone")]
    Gone,
    #[error("forward: {0}")]
    Store(#[from] store::Error),
    #[error("forward: {0}")]
    Routing(#[from] routing::Error),
}

/// Cloneable handle for sending commands to the forward task.
#[derive(Clone)]
pub(crate) struct Handle {
    commands: mpsc::Sender<Command>,
}

impl Handle {
    pub(super) fn channel() -> (Self, mpsc::Receiver<Command>) {
        let (commands, received) = mpsc::channel(WAITING);
        (Self { commands }, received)
    }

    async fn ask<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<T>) -> Command,
    ) -> Result<T, Error> {
        let (reply, answer) = oneshot::channel();
        self.commands.send(command(reply)).await.map_err(|_| Error::Gone)?;
        answer.await.map_err(|_| Error::Gone)
    }

    async fn ask_about<T>(
        &self,
        remote: &station::Id,
        request: impl FnOnce(oneshot::Sender<T>) -> PartnerRequest,
    ) -> Result<T, Error> {
        self.ask(|reply| Command::Partner { remote: *remote, request: request(reply) }).await
    }

    pub(crate) async fn address(
        &self,
        caller: Caller,
        kind: message::Type,
        dst: message::Destination,
    ) -> Result<Result<Addressed, Unsent>, Error> {
        self.ask(|reply| Command::Address { caller, kind, dst, reply }).await
    }

    pub(crate) async fn submit(
        &self,
        caller: Caller,
        delivery: Delivery,
    ) -> Result<Result<Accepted, Rejection>, Error> {
        self.ask(|reply| Command::Submit { caller, delivery, reply }).await
    }

    pub(crate) async fn receive_message(
        &self,
        caller: Caller,
        delivery: Delivery,
    ) -> Result<Result<message::Id, Rejection>, Error> {
        self.ask(|reply| Command::ReceiveMessage { caller, delivery, reply }).await
    }

    pub(crate) async fn receive_from_internet(
        &self,
        delivery: Delivery,
    ) -> Result<Result<message::Id, Rejection>, Error> {
        self.ask(|reply| Command::ReceiveFromInternet { delivery, reply }).await
    }

    pub(crate) async fn released(&self, msg_id: message::Id) -> Result<(), Error> {
        Ok(self.ask(|reply| Command::Released { msg_id, reply }).await??)
    }

    pub(crate) async fn decide(
        &self,
        caller: Caller,
        proposals: Vec<Proposal>,
    ) -> Result<Vec<Decision>, Error> {
        self.ask(|reply| Command::Decide { caller, proposals, reply }).await
    }

    pub(crate) async fn route_pending(&self) -> Result<usize, Error> {
        Ok(self.ask(|reply| Command::RoutePending { reply }).await??)
    }

    pub(crate) async fn confirm_sent(
        &self,
        msg_id: message::Id,
        remote: station::Id,
    ) -> Result<(), Error> {
        Ok(self.ask_about(&remote, |reply| PartnerRequest::ConfirmSent { msg_id, reply }).await??)
    }

    pub(crate) async fn run_housekeeping(&self) -> Result<HousekeepingResult, Error> {
        self.ask(|reply| Command::RunHousekeeping { reply }).await
    }

    pub(crate) async fn partners(&self) -> Result<Vec<Partner>, Error> {
        Ok(self.ask(|reply| Command::Partners { reply }).await??)
    }

    pub(crate) async fn partner(&self, remote: &station::Id) -> Result<Option<Partner>, Error> {
        Ok(self.ask_about(remote, |reply| PartnerRequest::Status { reply }).await??)
    }

    pub(crate) async fn tx_queue(&self, remote: &station::Id) -> Result<Vec<TxEntry>, Error> {
        Ok(self.ask_about(remote, |reply| PartnerRequest::TxQueue { reply }).await??)
    }

    pub(crate) async fn reached(&self, remote: &station::Id) -> Result<(), Error> {
        self.ask_about(remote, |reply| PartnerRequest::Reached { reply }).await
    }

    pub(crate) async fn session_ended(
        &self,
        remote: &station::Id,
        msg_ids: Vec<message::Id>,
        outcome: Outcome,
    ) -> Result<(), Error> {
        let ended = |reply| PartnerRequest::SessionEnded { msg_ids, outcome, reply };
        Ok(self.ask_about(remote, ended).await??)
    }

    pub(crate) async fn offer(&self, remote: &station::Id) -> Result<Option<Offer>, Error> {
        self.ask_about(remote, |reply| PartnerRequest::Offer { reply }).await
    }

    pub(crate) async fn forward_now(&self, remote: &station::Id) -> Result<Called, Error> {
        self.ask_about(remote, |reply| PartnerRequest::ForwardNow { reply }).await
    }

    pub(crate) async fn run_queue(&self, remote: &station::Id) -> Result<(), Error> {
        Ok(self.ask_about(remote, |reply| PartnerRequest::RunQueue { reply }).await??)
    }

    pub(crate) async fn queue_for(
        &self,
        remote: &station::Id,
        msg_ids: Vec<message::Id>,
    ) -> Result<Queuing, Error> {
        Ok(self.ask_about(remote, |reply| PartnerRequest::QueueFor { msg_ids, reply }).await??)
    }

    pub(crate) async fn reroute(&self) -> Result<usize, Error> {
        Ok(self.ask(|reply| Command::Reroute { reply }).await??)
    }

    pub(crate) async fn stop_forwarding(&self) -> Result<(), Error> {
        self.ask(|reply| Command::StopForwarding { reply }).await
    }

    pub(crate) async fn end_calls(&self) -> Result<(), Error> {
        self.ask(|reply| Command::EndCalls { reply }).await?.wait().await;
        Ok(())
    }
}
