// SPDX-License-Identifier: ISC

use station_api::v1;
use tonic::{Request, Response, Status};

use messagesd_client::forward::bridge as wire;
use messagesd_client::forward::{Error as ForwardError, Handle};
use urf::types::{message, station};

pub(super) struct Forward {
    pub(super) handle: Handle,
}

fn gone(e: impl std::fmt::Display) -> Status {
    Status::unavailable(e.to_string())
}

fn malformed(e: impl std::fmt::Display) -> Status {
    Status::invalid_argument(e.to_string())
}

fn remote(request: v1::PartnerRequest) -> Result<station::Id, Status> {
    wire::station(request.remote).map_err(malformed)
}

fn listed(remote: station::Id, queued: usize) -> v1::Partner {
    v1::Partner {
        remote: Some(wire::address(remote)),
        queued: u64::try_from(queued).unwrap_or(u64::MAX),
    }
}

fn routed(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX)
}

#[tonic::async_trait]
impl v1::forward_server::Forward for Forward {
    async fn receive_message(
        &self,
        request: Request<v1::ReceiveMessageRequest>,
    ) -> Result<Response<v1::ReceiveMessageReply>, Status> {
        use v1::receive_message_reply::Outcome;
        let delivery = request
            .into_inner()
            .delivery
            .ok_or_else(|| Status::invalid_argument("delivery is unset"))?;
        let delivery = wire::read_delivery(delivery).map_err(malformed)?;
        let outcome = match self.handle.receive_message(delivery).await {
            Ok(id) => Outcome::Stored(id.0),
            Err(ForwardError::Rejected(rejection)) => match wire::rejection(&rejection) {
                Some(reason) => Outcome::Rejected(reason.into()),
                None => return Err(Status::internal(rejection.to_string())),
            },
            Err(e) => return Err(gone(e)),
        };
        Ok(Response::new(v1::ReceiveMessageReply { outcome: Some(outcome) }))
    }

    async fn dispositions(
        &self,
        request: Request<v1::DispositionsRequest>,
    ) -> Result<Response<v1::DispositionsReply>, Status> {
        let proposals = request
            .into_inner()
            .proposals
            .into_iter()
            .map(wire::read_proposal)
            .collect::<Result<Vec<_>, _>>()
            .map_err(malformed)?;
        let decided = self.handle.dispositions(proposals).await.map_err(gone)?;
        let dispositions = decided.iter().map(wire::disposition).collect();
        Ok(Response::new(v1::DispositionsReply { dispositions }))
    }

    async fn reached(
        &self,
        request: Request<v1::PartnerRequest>,
    ) -> Result<Response<v1::ReachedReply>, Status> {
        self.handle.reached(&remote(request.into_inner())?).await.map_err(gone)?;
        Ok(Response::new(v1::ReachedReply {}))
    }

    async fn session_ended(
        &self,
        request: Request<v1::SessionEndedRequest>,
    ) -> Result<Response<v1::SessionEndedReply>, Status> {
        let (remote, destinations, outcome) =
            wire::read_session_ended(request.into_inner()).map_err(malformed)?;
        self.handle.session_ended(&remote, destinations, outcome).await.map_err(gone)?;
        Ok(Response::new(v1::SessionEndedReply {}))
    }

    async fn forward_now(
        &self,
        request: Request<v1::PartnerRequest>,
    ) -> Result<Response<v1::ForwardNowReply>, Status> {
        let called = self.handle.forward_now(&remote(request.into_inner())?).await.map_err(gone)?;
        Ok(Response::new(v1::ForwardNowReply { called: wire::called(called).into() }))
    }

    async fn route_pending(
        &self,
        _: Request<v1::RoutePendingRequest>,
    ) -> Result<Response<v1::RoutePendingReply>, Status> {
        let count = self.handle.route_pending().await.map_err(gone)?;
        Ok(Response::new(v1::RoutePendingReply { routed: routed(count) }))
    }

    async fn run_housekeeping(
        &self,
        _: Request<v1::RunHousekeepingRequest>,
    ) -> Result<Response<v1::RunHousekeepingReply>, Status> {
        let result = self.handle.run_housekeeping().await.map_err(gone)?;
        Ok(Response::new(wire::housekept(&result)))
    }

    async fn partners(
        &self,
        _: Request<v1::PartnersRequest>,
    ) -> Result<Response<v1::PartnersReply>, Status> {
        let partners = self.handle.partners().await.map_err(gone)?;
        let partners = partners.iter().map(|(id, p)| listed(*id, p.queued)).collect();
        Ok(Response::new(v1::PartnersReply { partners }))
    }

    async fn partner(
        &self,
        request: Request<v1::PartnerRequest>,
    ) -> Result<Response<v1::PartnerReply>, Status> {
        let remote = remote(request.into_inner())?;
        let partner = self.handle.partner(&remote).await.map_err(gone)?;
        let partner = partner.map(|p| listed(remote, p.queued));
        Ok(Response::new(v1::PartnerReply { partner }))
    }

    async fn tx_queue(
        &self,
        request: Request<v1::PartnerRequest>,
    ) -> Result<Response<v1::TxQueueReply>, Status> {
        let queued = self.handle.tx_queue(&remote(request.into_inner())?).await.map_err(gone)?;
        let entries = queued.iter().map(wire::tx_entry).collect();
        Ok(Response::new(v1::TxQueueReply { entries }))
    }

    async fn offer(
        &self,
        request: Request<v1::PartnerRequest>,
    ) -> Result<Response<v1::OfferReply>, Status> {
        let offer = self.handle.offer(&remote(request.into_inner())?).await.map_err(gone)?;
        Ok(Response::new(v1::OfferReply { offer: offer.as_ref().map(wire::offer) }))
    }

    async fn confirm_sent(
        &self,
        request: Request<v1::ConfirmSentRequest>,
    ) -> Result<Response<v1::ConfirmSentReply>, Status> {
        let request = request.into_inner();
        let remote = wire::station(request.remote).map_err(malformed)?;
        self.handle.confirm_sent(message::Id(request.message), remote).await.map_err(gone)?;
        Ok(Response::new(v1::ConfirmSentReply {}))
    }

    async fn queue_for(
        &self,
        request: Request<v1::QueueForRequest>,
    ) -> Result<Response<v1::QueueForReply>, Status> {
        let request = request.into_inner();
        let remote = wire::station(request.remote).map_err(malformed)?;
        let ids = request.messages.into_iter().map(message::Id).collect();
        let queuing = self.handle.queue_for(&remote, ids).await.map_err(gone)?;
        Ok(Response::new(wire::queuing(&queuing)))
    }

    async fn reroute(
        &self,
        _: Request<v1::RerouteRequest>,
    ) -> Result<Response<v1::RerouteReply>, Status> {
        let count = self.handle.reroute().await.map_err(gone)?;
        Ok(Response::new(v1::RerouteReply { routed: routed(count) }))
    }

    async fn is_partner(
        &self,
        request: Request<v1::PartnerRequest>,
    ) -> Result<Response<v1::IsPartnerReply>, Status> {
        let partner = self.handle.is_partner(&remote(request.into_inner())?).await.map_err(gone)?;
        Ok(Response::new(v1::IsPartnerReply { partner }))
    }
}

#[cfg(test)]
mod tests;
