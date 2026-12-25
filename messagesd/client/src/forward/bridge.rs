// SPDX-License-Identifier: ISC

use std::sync::Arc;

use messages_api::v1;
use messages_api::v1::control_client::ControlClient;
use messages_api::v1::forward_client::ForwardClient;
use tokio::sync::{mpsc, oneshot};
use tokio_stream::wrappers::ReceiverStream;
use tonic::Streaming;
use tonic::transport::Channel;
use urf::calls::{Calls, Service};
use urf::config::ForwardRemoteConfig;
use urf::mail::Delivery;
use urf::mail::fwd_history::Outcome;
use urf::mail::message;
use urf::station;
use urf::store::StoreError;
use urf_forward::fbb::proposal::{Disposition, Proposal};
use urf_forward::fbb::sid::Offer;
use urf_forward::session::TxEntry;

use crate::delivery::Accepted;
use crate::forward::{
    Call, Called, Command, FORWARD_CMD_CAPACITY, Handle, HousekeepingResult, Partner, Queuing,
    Rejection, Reply,
};
use crate::wire;
use crate::wire::forward as codec;

#[derive(Clone)]
struct Bridge {
    calls: Calls,
    forward: Service<ForwardClient<Channel>>,
    partners: Arc<[Arc<ForwardRemoteConfig>]>,
}

pub(crate) fn spawn(calls: &Calls, partners: &[ForwardRemoteConfig]) -> Handle {
    let (commands, mut received) = mpsc::channel(FORWARD_CMD_CAPACITY);
    let client = ForwardClient::new(calls.channel()).max_decoding_message_size(usize::MAX);
    let bridge = Bridge {
        calls: calls.clone(),
        forward: Service::new(calls.clone(), client, wire::failed),
        partners: partners.iter().cloned().map(Arc::new).collect(),
    };
    calls.spawn(async move {
        while let Some(command) = received.recv().await {
            tokio::spawn(bridge.clone().serve(command));
        }
    });
    Handle::new(commands)
}

async fn answer<T>(reply: Reply<T>, asked: impl Future<Output = Result<T, StoreError>>) {
    let _ = reply.send(asked.await);
}

impl Bridge {
    async fn serve(self, command: Command) {
        match command {
            Command::ReceiveMessage { delivery, reply } => {
                let _ = reply.send(self.receive(delivery).await);
            }
            Command::Dispositions { proposals, reply } => {
                answer(reply, self.dispositions(&proposals)).await;
            }
            Command::RoutePending { reply } => answer(reply, self.route_pending()).await,
            Command::Reroute { reply } => answer(reply, self.reroute()).await,
            Command::RunHousekeeping { reply } => answer(reply, self.run_housekeeping()).await,
            Command::Partners { reply } => answer(reply, self.list_partners()).await,
            Command::Partner { remote, reply } => answer(reply, self.partner(remote)).await,
            Command::Offer { remote, reply } => answer(reply, self.offer(remote)).await,
            Command::TxQueue { remote, reply } => answer(reply, self.tx_queue(remote)).await,
            Command::ConfirmSent { msg_id, remote, reply } => {
                answer(reply, self.confirm_sent(msg_id, remote)).await;
            }
            Command::Reached { remote, reply } => answer(reply, self.reached(remote)).await,
            Command::SessionEnded { remote, destinations, outcome, reply } => {
                answer(reply, self.session_ended(remote, &destinations, outcome)).await;
            }
            Command::QueueFor { remote, msg_ids, reply } => {
                answer(reply, self.queue_for(remote, &msg_ids)).await;
            }
            Command::ForwardNow { remote, reply } => answer(reply, self.forward_now(remote)).await,
            Command::RunQueue { remote, reply } => answer(reply, self.run_queue(remote)).await,
            Command::PlaceCalls { reply } => answer(reply, self.place_calls()).await,
            Command::StopForwarding { reply } => answer(reply, self.stop_forwarding()).await,
        }
    }

    async fn receive(&self, delivery: Delivery) -> Result<message::Id, Rejection> {
        codec::within_largest(&delivery)?;
        let request = v1::ReceiveRequest { delivery: Some(codec::delivery(delivery)) };
        let reply =
            self.forward.ask(|mut client| async move { client.receive(request).await }).await?;
        wire::replied(codec::read_verdict(reply.verdict))?.map(Accepted::id)
    }

    async fn dispositions(&self, proposals: &[Proposal]) -> Result<Vec<Disposition>, StoreError> {
        let request =
            v1::DecideRequest { proposals: proposals.iter().map(codec::proposal).collect() };
        let reply =
            self.forward.ask(|mut client| async move { client.decide(request).await }).await?;
        wire::replied(reply.dispositions.into_iter().map(codec::read_disposition).collect())
    }

    async fn route_pending(&self) -> Result<usize, StoreError> {
        let request = v1::RoutePendingRequest {};
        let reply = self
            .forward
            .ask(|mut client| async move { client.route_pending(request).await })
            .await?;
        wire::replied(wire::read_count("routed", reply.routed))
    }

    async fn reroute(&self) -> Result<usize, StoreError> {
        let request = v1::RerouteRequest {};
        let reply =
            self.forward.ask(|mut client| async move { client.reroute(request).await }).await?;
        wire::replied(wire::read_count("routed", reply.routed))
    }

    async fn run_housekeeping(&self) -> Result<HousekeepingResult, StoreError> {
        let request = v1::RunHousekeepingRequest {};
        let mut client = self.forward.client();
        let asked =
            self.calls.ask_without_limit(async move { client.run_housekeeping(request).await });
        let reply = asked.await.map_err(|error| wire::failed(&error))?;
        wire::replied(codec::read_housekept(reply.get_ref()))
    }

    fn configured(
        &self,
        listed: &v1::Partner,
    ) -> Result<Option<(station::Id, Partner)>, StoreError> {
        let id = wire::replied(wire::read_partner("partner", &listed.partner))?;
        let queued = wire::replied(wire::read_count("queued", listed.queued))?;
        let config = self.partners.iter().find(|config| config.id == id);
        Ok(config.map(|config| (id, Partner { config: config.clone(), queued })))
    }

    async fn list_partners(&self) -> Result<Vec<(station::Id, Partner)>, StoreError> {
        let request = v1::ListPartnersRequest {};
        let reply = self
            .forward
            .ask(|mut client| async move { client.list_partners(request).await })
            .await?;
        reply.partners.iter().filter_map(|listed| self.configured(listed).transpose()).collect()
    }

    async fn partner(&self, remote: station::Id) -> Result<Option<Partner>, StoreError> {
        let request = v1::GetPartnerRequest { partner: remote.to_string() };
        let reply =
            self.forward.ask(|mut client| async move { client.get_partner(request).await }).await?;
        let Some(listed) = reply.partner else { return Ok(None) };
        Ok(self.configured(&listed)?.map(|(_, partner)| partner))
    }

    async fn offer(&self, remote: station::Id) -> Result<Option<Offer>, StoreError> {
        let request = v1::GetOfferRequest { partner: remote.to_string() };
        let reply =
            self.forward.ask(|mut client| async move { client.get_offer(request).await }).await?;
        wire::replied(reply.offer.map(codec::read_offer).transpose())
    }

    async fn tx_queue(&self, remote: station::Id) -> Result<Vec<TxEntry>, StoreError> {
        let request = v1::ListOutgoingRequest { partner: remote.to_string() };
        let mut client = self.forward.client();
        let listed = self.calls.ask(async move {
            let mut listing = client.list_outgoing(request).await?.into_inner();
            let mut listed = Vec::new();
            while let Some(message) = listing.message().await? {
                listed.push(message);
            }
            Ok(listed)
        });
        let listed = listed.await.map_err(|error| wire::failed(&error))?;
        wire::replied(listed.into_iter().map(codec::read_outgoing).collect())
    }

    async fn confirm_sent(&self, id: message::Id, remote: station::Id) -> Result<(), StoreError> {
        let request = v1::ConfirmSentRequest { id: id.0, partner: remote.to_string() };
        self.forward
            .ask(|mut client| async move { client.confirm_sent(request).await })
            .await
            .map(drop)
    }

    async fn reached(&self, remote: station::Id) -> Result<(), StoreError> {
        let request = v1::NoteReachedRequest { partner: remote.to_string() };
        self.forward
            .ask(|mut client| async move { client.note_reached(request).await })
            .await
            .map(drop)
    }

    async fn session_ended(
        &self,
        remote: station::Id,
        destinations: &[message::At],
        outcome: Outcome,
    ) -> Result<(), StoreError> {
        let request = codec::session_ended(&remote, destinations, outcome);
        self.forward
            .ask(|mut client| async move { client.end_session(request).await })
            .await
            .map(drop)
    }

    async fn queue_for(
        &self,
        remote: station::Id,
        messages: &[message::Id],
    ) -> Result<Queuing, StoreError> {
        let request = codec::queue_for(&remote, messages);
        let reply =
            self.forward.ask(|mut client| async move { client.queue_for(request).await }).await?;
        wire::replied(codec::read_queuing(reply))
    }

    async fn forward_now(&self, remote: station::Id) -> Result<Called, StoreError> {
        let request = v1::ForwardNowRequest { partner: remote.to_string() };
        let reply =
            self.forward.ask(|mut client| async move { client.forward_now(request).await }).await?;
        wire::replied(codec::read_called(reply.outcome()))
    }

    async fn run_queue(&self, remote: station::Id) -> Result<(), StoreError> {
        let request = v1::RunQueueRequest { partner: remote.to_string() };
        self.forward
            .ask(|mut client| async move { client.run_queue(request).await })
            .await
            .map(drop)
    }

    async fn stop_forwarding(&self) -> Result<(), StoreError> {
        let mut client = ControlClient::new(self.calls.channel());
        let asked = self
            .calls
            .ask(async move { client.stop_forwarding(v1::StopForwardingRequest {}).await });
        asked.await.map(drop).map_err(|error| wire::failed(&error))
    }

    async fn place_calls(&self) -> Result<mpsc::Receiver<Call>, StoreError> {
        let (outcomes, placed) = mpsc::channel(1);
        let to_place = self
            .forward
            .ask(|mut client| async move { client.place_calls(ReceiverStream::new(placed)).await })
            .await?;
        let (calls, placing) = mpsc::channel(1);
        let bridge = self.clone();
        self.calls.spawn(async move {
            tokio::select! {
                () = calls.closed() => {}
                relayed = relay(to_place, &outcomes, &calls) => if let Err(e) = relayed {
                    log::warn!("the calls to place have ended: {e}");
                },
            }
            drop(bridge);
        });
        Ok(placing)
    }
}

async fn relay(
    mut to_place: Streaming<v1::CallToPlace>,
    outcomes: &mpsc::Sender<v1::PlacedCall>,
    calls: &mpsc::Sender<Call>,
) -> Result<(), StoreError> {
    while let Some(call) = to_place.message().await.map_err(|status| wire::error(&status))? {
        let remote = wire::replied(wire::read_partner("partner", &call.partner))?;
        let (reply, placed) = oneshot::channel();
        if calls.send(Call { remote, reply }).await.is_err() {
            return Ok(());
        }
        let called = match placed.await {
            Ok(Ok(called)) => called,
            Ok(Err(_)) | Err(_) => Called::Failed,
        };
        let outcome = v1::PlacedCall { outcome: codec::called(called).into() };
        if outcomes.send(outcome).await.is_err() {
            return Ok(());
        }
    }
    Ok(())
}
