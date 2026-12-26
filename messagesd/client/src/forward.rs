// SPDX-License-Identifier: ISC

//! The [`Handle`] to the forward task.  The task itself is in
//! messagesd (`messagesd::forward`).

pub mod abtp;
pub mod session;

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;

use messages_api::v1;
use messages_api::v1::control_client::ControlClient;
use messages_api::v1::forward_client::ForwardClient;
use tokio::sync::{mpsc, oneshot};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;
use tonic::Streaming;
use tonic::transport::Channel;

use urf::calls::{Calls, Service};
use urf::circuit::{Idle, Loss, Received, Reset};
use urf::station;
use urf_config::ForwardRemoteConfig;
use urf_forward::fbb::proposal::Disposition;
use urf_forward::fbb::proposal::Proposal;
use urf_forward::fbb::sid::Offer;
use urf_forward::session::TxEntry;
use urf_mail::Delivery;
use urf_mail::message;

use crate::Error;
use crate::delivery::Accepted;
use crate::fwd_history::Outcome;
use crate::wire;
use crate::wire::forward as codec;

#[derive(Debug, thiserror::Error)]
pub enum Rejection<E = Error> {
    #[error("rejected by filter")]
    Filtered,
    #[error("duplicate BID: {0}")]
    DuplicateBid(message::Bid),
    #[error("the station has no gateway to Internet mail")]
    NoGateway,
    #[error("{0}")]
    Store(E),
}

impl Rejection {
    pub fn is_too_large(&self) -> bool {
        matches!(self, Self::Store(Error::Refused(crate::Refusal::TooLarge { .. })))
    }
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

impl From<Idle> for Gone {
    fn from(Idle(limit): Idle) -> Self {
        Self::Silent(limit)
    }
}

impl Gone {
    pub fn heard(received: Received) -> Result<Option<Bytes>, Self> {
        match received {
            Received::Data(data) => Ok(Some(data)),
            Received::Terminal(_) => Ok(None),
            Received::Reset(reset) => Err(Self::Reset(reset)),
            Received::Lost(loss) => Err(Self::Lost(loss)),
            Received::Closed(_) => Err(Self::HungUp),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Partner {
    pub config: Arc<ForwardRemoteConfig>,
    pub queued: usize,
}

impl From<Error> for Rejection {
    fn from(e: Error) -> Self {
        match e {
            Error::Refused(crate::Refusal::DuplicateBid(bid)) => Self::DuplicateBid(bid),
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

#[derive(Debug)]
pub struct Call {
    pub remote: station::Id,
    pub reply: oneshot::Sender<Called>,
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
    Unsendable { id: message::Id, why: Unsendable },
}

impl Queued {
    pub fn id(self) -> message::Id {
        match self {
            Self::Queued(id) | Self::NotFound(id) | Self::Unsendable { id, .. } => id,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Unsendable {
    #[error("is killed")]
    Killed,
    #[error("is held")]
    Held,
    #[error("is done")]
    Done,
    #[error("is claimed by a traffic handler")]
    Claimed,
    #[error("is addressed to the Internet")]
    ToInternet,
}

/// Cloneable handle to the forward task.
#[derive(Clone)]
pub struct Handle {
    calls: Calls,
    forward: Service<ForwardClient<Channel>, Error>,
    partners: Arc<[Arc<ForwardRemoteConfig>]>,
}

impl Handle {
    pub(crate) fn new(calls: Calls, partners: &[ForwardRemoteConfig]) -> Self {
        let client = ForwardClient::new(calls.channel()).max_decoding_message_size(usize::MAX);
        Self {
            calls: calls.clone(),
            forward: Service::new(calls, client, wire::failed),
            partners: partners.iter().cloned().map(Arc::new).collect(),
        }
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
        let request = v1::RoutePendingRequest {};
        let reply = self
            .forward
            .ask(|mut client| async move { client.route_pending(request).await })
            .await?;
        wire::replied(wire::read_count("routed", reply.routed))
    }

    /// Receive a forwarded message from a remote station.
    pub async fn receive_message(&self, delivery: Delivery) -> Result<message::Id, Rejection> {
        codec::within_largest(&delivery).map_err(Error::from)?;
        let request = v1::ReceiveRequest { delivery: Some(codec::delivery(delivery)) };
        let reply =
            self.forward.ask(|mut client| async move { client.receive(request).await }).await?;
        wire::replied(codec::read_verdict(reply.verdict))?.map(Accepted::id)
    }

    pub async fn receive_from_internet(
        &self,
        delivery: Delivery,
    ) -> Result<message::Id, Rejection> {
        codec::within_largest(&delivery).map_err(Error::from)?;
        let request = v1::ReceiveRequest { delivery: Some(codec::delivery(delivery)) };
        let reply = self
            .forward
            .ask(|mut client| async move { client.receive_from_internet(request).await })
            .await?;
        wire::replied(codec::read_verdict(reply.verdict))?.map(Accepted::id)
    }

    pub async fn store(&self, delivery: Delivery, remote: &station::Id) -> Result<(), Rejection> {
        let (from, dst) = (delivery.from.clone(), delivery.dst.clone());
        match self.receive_message(delivery).await {
            Ok(msg_id) => {
                log::info!("Forward[{remote}]: stored message #{msg_id} from {from} to {dst}");
                Ok(())
            }
            Err(refusal @ (Rejection::Filtered | Rejection::DuplicateBid(_))) => {
                log::info!("Forward[{remote}]: store refused: {refusal}");
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// Decide which of a partner's proposals to accept: a known BID
    /// is declined.
    pub async fn dispositions(&self, proposals: Vec<Proposal>) -> Result<Vec<Disposition>, Error> {
        let request =
            v1::DecideRequest { proposals: proposals.iter().map(codec::proposal).collect() };
        let reply =
            self.forward.ask(|mut client| async move { client.decide(request).await }).await?;
        wire::replied(reply.dispositions.into_iter().map(codec::read_disposition).collect())
    }

    /// Confirm successful delivery of a message to a remote.
    pub async fn confirm_sent(
        &self,
        msg_id: message::Id,
        remote: station::Id,
    ) -> Result<(), Error> {
        let request = v1::ConfirmSentRequest { id: msg_id.0, partner: remote.to_string() };
        self.forward
            .ask(|mut client| async move { client.confirm_sent(request).await })
            .await
            .map(drop)
    }

    /// Run housekeeping and return its counts.
    pub async fn run_housekeeping(&self) -> Result<HousekeepingResult, Error> {
        let request = v1::RunHousekeepingRequest {};
        let mut client = self.forward.client();
        let asked =
            self.calls.ask_without_limit(async move { client.run_housekeeping(request).await });
        let reply = asked.await.map_err(wire::failed)?;
        wire::replied(codec::read_housekept(reply.get_ref()))
    }

    pub async fn partners(&self) -> Result<Vec<(station::Id, Partner)>, Error> {
        let request = v1::ListPartnersRequest {};
        let reply = self
            .forward
            .ask(|mut client| async move { client.list_partners(request).await })
            .await?;
        reply.partners.iter().filter_map(|listed| self.configured(listed).transpose()).collect()
    }

    pub async fn partner(&self, remote: &station::Id) -> Result<Option<Partner>, Error> {
        let request = v1::GetPartnerRequest { partner: remote.to_string() };
        let reply =
            self.forward.ask(|mut client| async move { client.get_partner(request).await }).await?;
        let Some(listed) = reply.partner else { return Ok(None) };
        Ok(self.configured(&listed)?.map(|(_, partner)| partner))
    }

    pub async fn tx_queue(&self, remote: &station::Id) -> Result<Vec<TxEntry>, Error> {
        let request = v1::ListOutgoingRequest { partner: remote.to_string() };
        let mut client = self.forward.client();
        let listed: Result<Vec<_>, _> = self
            .calls
            .ask(async move { client.list_outgoing(request).await?.into_inner().collect().await })
            .await;
        let listed = listed.map_err(wire::failed)?;
        wire::replied(listed.into_iter().map(codec::read_outgoing).collect())
    }

    pub async fn reached(&self, remote: &station::Id) -> Result<(), Error> {
        let request = v1::NoteReachedRequest { partner: remote.to_string() };
        self.forward
            .ask(|mut client| async move { client.note_reached(request).await })
            .await
            .map(drop)
    }

    pub async fn session_ended(
        &self,
        remote: &station::Id,
        messages: Vec<message::Id>,
        outcome: Outcome,
    ) -> Result<(), Error> {
        let request = codec::session_ended(remote, &messages, outcome);
        self.forward
            .ask(|mut client| async move { client.end_session(request).await })
            .await
            .map(drop)
    }

    pub async fn offer(&self, remote: &station::Id) -> Result<Option<Offer>, Error> {
        let request = v1::GetOfferRequest { partner: remote.to_string() };
        let reply =
            self.forward.ask(|mut client| async move { client.get_offer(request).await }).await?;
        wire::replied(reply.offer.map(codec::read_offer).transpose())
    }

    pub async fn forward_now(&self, remote: &station::Id) -> Result<Called, Error> {
        let request = v1::ForwardNowRequest { partner: remote.to_string() };
        let reply =
            self.forward.ask(|mut client| async move { client.forward_now(request).await }).await?;
        wire::replied(codec::read_called(reply.outcome()))
    }

    pub async fn run_queue(&self, remote: &station::Id) -> Result<(), Error> {
        let request = v1::RunQueueRequest { partner: remote.to_string() };
        self.forward
            .ask(|mut client| async move { client.run_queue(request).await })
            .await
            .map(drop)
    }

    pub async fn place_calls(&self) -> Result<mpsc::Receiver<Call>, Error> {
        let (outcomes, placed) = mpsc::channel(1);
        let to_place = self
            .forward
            .ask(|mut client| async move { client.place_calls(ReceiverStream::new(placed)).await })
            .await?;
        let (calls, placing) = mpsc::channel(1);
        let handle = self.clone();
        tokio::spawn(async move {
            if let Err(e) = relay(to_place, &outcomes, &calls).await {
                log::warn!("the calls to place have ended: {e}");
            }
            drop(handle);
        });
        Ok(placing)
    }

    pub async fn queue_for(
        &self,
        remote: &station::Id,
        msg_ids: Vec<message::Id>,
    ) -> Result<Queuing, Error> {
        let request = codec::queue_for(remote, &msg_ids);
        let reply =
            self.forward.ask(|mut client| async move { client.queue_for(request).await }).await?;
        wire::replied(codec::read_queuing(reply))
    }

    pub async fn reroute(&self) -> Result<usize, Error> {
        let request = v1::RerouteRequest {};
        let reply =
            self.forward.ask(|mut client| async move { client.reroute(request).await }).await?;
        wire::replied(wire::read_count("routed", reply.routed))
    }

    pub async fn stop_forwarding(&self) -> Result<(), Error> {
        let mut client = ControlClient::new(self.calls.channel());
        let asked = self
            .calls
            .ask(async move { client.stop_forwarding(v1::StopForwardingRequest {}).await });
        asked.await.map(drop).map_err(wire::failed)
    }

    pub async fn is_partner(&self, remote: &station::Id) -> Result<bool, Error> {
        Ok(self.offer(remote).await?.is_some())
    }

    fn configured(&self, listed: &v1::Partner) -> Result<Option<(station::Id, Partner)>, Error> {
        let id = wire::replied(wire::read_partner("partner", &listed.partner))?;
        let queued = wire::replied(wire::read_count("queued", listed.queued))?;
        let config = self.partners.iter().find(|config| config.id == id);
        Ok(config.map(|config| (id, Partner { config: config.clone(), queued })))
    }
}

async fn relay(
    mut to_place: Streaming<v1::CallToPlace>,
    outcomes: &mpsc::Sender<v1::PlacedCall>,
    calls: &mpsc::Sender<Call>,
) -> Result<(), Error> {
    while let Some(call) = to_place.message().await.map_err(wire::error)? {
        let remote = wire::replied(wire::read_partner("partner", &call.partner))?;
        let (reply, placed) = oneshot::channel();
        if calls.send(Call { remote, reply }).await.is_err() {
            return Ok(());
        }
        let called = placed.await.unwrap_or(Called::Failed);
        let outcome = v1::PlacedCall { outcome: codec::called(called).into() };
        if outcomes.send(outcome).await.is_err() {
            return Ok(());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_circuit_says_is_data_nothing_or_the_reason_it_is_gone() {
        use urf::circuit::{Close, Loss, Received, Reset, ResetReason};
        let reset = Reset { reason: ResetReason::Remote, detail: "SABM".to_owned() };
        let loss = Loss::Reassembly;
        let data = bytes::Bytes::from_static(b"FF\r");
        assert_eq!(Gone::heard(Received::Data(data.clone())), Ok(Some(data)));
        assert_eq!(
            Gone::heard(Received::Terminal(urf::circuit::Terminal::Binary(false))),
            Ok(None)
        );
        assert_eq!(Gone::heard(Received::Reset(reset.clone())), Err(Gone::Reset(reset)));
        assert_eq!(Gone::heard(Received::Lost(loss)), Err(Gone::Lost(loss)));
        assert_eq!(Gone::heard(Received::Closed(Close::normal())), Err(Gone::HungUp));
    }

    #[test]
    fn why_a_partner_is_gone_reads_as_a_reason() {
        assert_eq!(Gone::Silent(Duration::from_secs(300)).to_string(), "no answer in 300s");
        assert_eq!(Gone::HungUp.to_string(), "the partner hung up");
    }

    #[test]
    fn why_a_message_was_refused_reads_as_a_reason() {
        let known = message::Bid::new("X").unwrap();
        assert_eq!(Rejection::<Error>::DuplicateBid(known).to_string(), "duplicate BID: X");
    }
}
