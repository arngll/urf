// SPDX-License-Identifier: ISC

use std::pin::Pin;
use std::time::Duration;

use messages_api::v1;
use messagesd_client::delivery::Accepted;
use messagesd_client::forward::{Call, Called, Partner};
use messagesd_client::wire;
use messagesd_client::wire::forward as codec;
use tokio::sync::mpsc;
use tokio_stream::Stream;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status, Streaming};
use urf::station;
use urf_mail::Delivery;
use urf_mail::message;

use super::well_formed;
use crate::delivery::Rejection;
use crate::forward::{Error, Handle};
use crate::status;

const PLACED_WITHIN: Duration = Duration::from_secs(10);

pub(super) struct Forward {
    pub(super) handle: Handle,
}

pub(super) fn refused(error: &Error) -> Status {
    log::debug!("refused: {error}");
    status::of_forward(error)
}

fn partner(text: &str) -> Result<station::Id, Status> {
    well_formed(wire::read_partner("partner", text))
}

fn listed(partner: &Partner) -> v1::Partner {
    v1::Partner { partner: partner.config.id.to_string(), queued: wire::count(partner.queued) }
}

async fn relay(
    mut calls: mpsc::Receiver<Call>,
    mut placed: Streaming<v1::PlacedCall>,
    to_place: mpsc::Sender<Result<v1::CallToPlace, Status>>,
) {
    while let Some(Call { remote, reply }) = calls.recv().await {
        let asked = v1::CallToPlace { partner: remote.to_string() };
        if to_place.send(Ok(asked)).await.is_err() {
            return;
        }
        let Some(called) = outcome(&remote, &mut placed).await else { return };
        let _ = reply.send(called);
    }
}

async fn outcome(remote: &station::Id, placed: &mut Streaming<v1::PlacedCall>) -> Option<Called> {
    match tokio::time::timeout(PLACED_WITHIN, placed.message()).await {
        Ok(Ok(Some(outcome))) => codec::read_called(outcome.outcome())
            .inspect_err(|e| log::warn!("Forward[{remote}]: how the call went: {e}"))
            .ok(),
        Ok(Ok(None)) => None,
        Ok(Err(status)) => {
            log::warn!("Forward[{remote}]: what places calls has gone: {}", status.message());
            None
        }
        Err(_) => {
            log::warn!("Forward[{remote}]: what places calls did not answer");
            None
        }
    }
}

fn received(request: Request<v1::ReceiveRequest>) -> Result<Delivery, Status> {
    let delivery = well_formed(codec::read_delivery(request.into_inner().delivery))?;
    codec::within_largest(&delivery).map_err(|e| wire::refusal(&e))?;
    Ok(delivery)
}

fn verdict(
    stored: Result<message::Id, Rejection>,
) -> Result<Response<v1::ReceiveReply>, Status> {
    let verdict = match stored {
        Ok(id) => codec::accepted(Accepted::Stored(id)),
        Err(rejection) => codec::rejected(rejection).map_err(|e| status::of_store(&e))?,
    };
    Ok(Response::new(v1::ReceiveReply { verdict: Some(verdict) }))
}

#[tonic::async_trait]
impl v1::forward_server::Forward for Forward {
    type ListOutgoingStream =
        Pin<Box<dyn Stream<Item = Result<v1::OutgoingMessage, Status>> + Send>>;
    type PlaceCallsStream = ReceiverStream<Result<v1::CallToPlace, Status>>;

    async fn receive(
        &self,
        request: Request<v1::ReceiveRequest>,
    ) -> Result<Response<v1::ReceiveReply>, Status> {
        let delivery = received(request)?;
        verdict(self.handle.receive_message(delivery).await.map_err(|e| refused(&e))?)
    }

    async fn receive_from_internet(
        &self,
        request: Request<v1::ReceiveRequest>,
    ) -> Result<Response<v1::ReceiveReply>, Status> {
        let delivery = received(request)?;
        verdict(self.handle.receive_from_internet(delivery).await.map_err(|e| refused(&e))?)
    }

    async fn decide(
        &self,
        request: Request<v1::DecideRequest>,
    ) -> Result<Response<v1::DecideReply>, Status> {
        let proposals = well_formed(codec::read_proposals(request.into_inner().proposals))?;
        let decided = self.handle.dispositions(proposals).await.map_err(|e| refused(&e))?;
        let dispositions = decided.iter().map(codec::disposition).collect();
        Ok(Response::new(v1::DecideReply { dispositions }))
    }

    async fn route_pending(
        &self,
        _: Request<v1::RoutePendingRequest>,
    ) -> Result<Response<v1::RoutePendingReply>, Status> {
        let routed = self.handle.route_pending().await.map_err(|e| refused(&e))?;
        Ok(Response::new(v1::RoutePendingReply { routed: wire::count(routed) }))
    }

    async fn reroute(
        &self,
        _: Request<v1::RerouteRequest>,
    ) -> Result<Response<v1::RerouteReply>, Status> {
        let routed = self.handle.reroute().await.map_err(|e| refused(&e))?;
        Ok(Response::new(v1::RerouteReply { routed: wire::count(routed) }))
    }

    async fn run_housekeeping(
        &self,
        _: Request<v1::RunHousekeepingRequest>,
    ) -> Result<Response<v1::RunHousekeepingReply>, Status> {
        let result = self.handle.run_housekeeping().await.map_err(|e| refused(&e))?;
        Ok(Response::new(codec::housekept(&result)))
    }

    async fn list_partners(
        &self,
        _: Request<v1::ListPartnersRequest>,
    ) -> Result<Response<v1::ListPartnersReply>, Status> {
        let partners = self.handle.partners().await.map_err(|e| refused(&e))?;
        let partners = partners.iter().map(|(_, partner)| listed(partner)).collect();
        Ok(Response::new(v1::ListPartnersReply { partners }))
    }

    async fn get_partner(
        &self,
        request: Request<v1::GetPartnerRequest>,
    ) -> Result<Response<v1::GetPartnerReply>, Status> {
        let remote = partner(&request.into_inner().partner)?;
        let found = self.handle.partner(&remote).await.map_err(|e| refused(&e))?;
        Ok(Response::new(v1::GetPartnerReply { partner: found.as_ref().map(listed) }))
    }

    async fn get_offer(
        &self,
        request: Request<v1::GetOfferRequest>,
    ) -> Result<Response<v1::GetOfferReply>, Status> {
        let remote = partner(&request.into_inner().partner)?;
        let offer = self.handle.offer(&remote).await.map_err(|e| refused(&e))?;
        Ok(Response::new(v1::GetOfferReply { offer: offer.as_ref().map(codec::offer) }))
    }

    async fn list_outgoing(
        &self,
        request: Request<v1::ListOutgoingRequest>,
    ) -> Result<Response<Self::ListOutgoingStream>, Status> {
        let remote = partner(&request.into_inner().partner)?;
        let queue = self.handle.tx_queue(&remote).await.map_err(|e| refused(&e))?;
        let queue = queue.into_iter().map(|entry| Ok(codec::outgoing(entry)));
        Ok(Response::new(Box::pin(tokio_stream::iter(queue))))
    }

    async fn confirm_sent(
        &self,
        request: Request<v1::ConfirmSentRequest>,
    ) -> Result<Response<v1::ConfirmSentReply>, Status> {
        let v1::ConfirmSentRequest { id, partner: remote } = request.into_inner();
        let remote = partner(&remote)?;
        self.handle.confirm_sent(message::Id(id), remote).await.map_err(|e| refused(&e))?;
        Ok(Response::new(v1::ConfirmSentReply {}))
    }

    async fn note_reached(
        &self,
        request: Request<v1::NoteReachedRequest>,
    ) -> Result<Response<v1::NoteReachedReply>, Status> {
        let remote = partner(&request.into_inner().partner)?;
        self.handle.reached(&remote).await.map_err(|e| refused(&e))?;
        Ok(Response::new(v1::NoteReachedReply {}))
    }

    async fn end_session(
        &self,
        request: Request<v1::EndSessionRequest>,
    ) -> Result<Response<v1::EndSessionReply>, Status> {
        let codec::Ended { remote, messages, outcome } =
            well_formed(codec::read_session_ended(request.into_inner()))?;
        self.handle.session_ended(&remote, messages, outcome).await.map_err(|e| refused(&e))?;
        Ok(Response::new(v1::EndSessionReply {}))
    }

    async fn queue_for(
        &self,
        request: Request<v1::QueueForRequest>,
    ) -> Result<Response<v1::QueueForReply>, Status> {
        let (remote, ids) = well_formed(codec::read_queue_for(request.into_inner()))?;
        let queuing = self.handle.queue_for(&remote, ids).await.map_err(|e| refused(&e))?;
        Ok(Response::new(codec::queuing(&queuing)))
    }

    async fn forward_now(
        &self,
        request: Request<v1::ForwardNowRequest>,
    ) -> Result<Response<v1::ForwardNowReply>, Status> {
        let remote = partner(&request.into_inner().partner)?;
        let called = self.handle.forward_now(&remote).await.map_err(|e| refused(&e))?;
        Ok(Response::new(v1::ForwardNowReply { outcome: codec::called(called).into() }))
    }

    async fn run_queue(
        &self,
        request: Request<v1::RunQueueRequest>,
    ) -> Result<Response<v1::RunQueueReply>, Status> {
        let remote = partner(&request.into_inner().partner)?;
        self.handle.run_queue(&remote).await.map_err(|e| refused(&e))?;
        Ok(Response::new(v1::RunQueueReply {}))
    }

    async fn place_calls(
        &self,
        request: Request<Streaming<v1::PlacedCall>>,
    ) -> Result<Response<Self::PlaceCallsStream>, Status> {
        let calls = self.handle.place_calls().await.map_err(|e| refused(&e))?;
        let (to_place, asked) = mpsc::channel(1);
        tokio::spawn(relay(calls, request.into_inner(), to_place));
        Ok(Response::new(ReceiverStream::new(asked)))
    }
}
