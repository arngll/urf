// SPDX-License-Identifier: ISC

use std::sync::Arc;

use messages_api::v1::control_server::ControlServer;
use messages_api::v1::forward_server::ForwardServer;
use messages_api::v1::history_server::HistoryServer;
use messages_api::v1::messages_server::MessagesServer;
use messages_api::v1::queue_server::QueueServer;
use messages_api::v1::traffic_server::TrafficServer;
use messagesd_client::LARGEST;
use messagesd_client::delivery::Accepted;
use tonic::Status;
use tonic::transport::Server;
use tonic::transport::server::Router;
use urf::service::well_formed;
use urf::time::Clock;
use urf_mail::Delivery;
use urf_mail::message;

use crate::Station;
use crate::delivery::{Rejection, Rules};
use crate::forward::Handle;
use crate::status;
use crate::store::{self, Stores};

mod control;
mod forward;
mod gate;
mod history;
mod messages;
mod queue;
mod traffic;

#[cfg(test)]
mod tests;

const LARGEST_REQUEST: usize = LARGEST + 1024 * 1024;

#[derive(Clone)]
pub(crate) struct Taking {
    store: store::message::Handle,
    rules: Arc<Rules>,
    isp_gateway: bool,
    clock: Clock,
}

impl Taking {
    pub(crate) fn of(station: &Station, stores: &Stores) -> Self {
        Self {
            store: stores.messages.clone(),
            rules: station
                .mail
                .as_ref()
                .map(|mail| Rules::of(mail, &station.id))
                .unwrap_or_default()
                .into(),
            isp_gateway: station.isp_gateway,
            clock: station.clock.clone(),
        }
    }

    fn accept(&self, delivery: &Delivery) -> Result<Accepted, Rejection> {
        if !self.isp_gateway && matches!(delivery.dst, message::Destination::Email(_)) {
            return Err(Rejection::NoGateway);
        }
        self.rules.accept(&self.store, delivery, None, self.clock.now())
    }
}

pub(crate) fn router(stores: Stores, taking: Taking, forward: Handle) -> Router {
    let Stores { messages, hadr } = stores;
    let traffic = traffic::Traffic { store: messages.clone(), clock: taking.clock.clone() };
    let served = MessagesServer::new(messages::Messages {
        store: messages.clone(),
        taking,
        forward: forward.clone(),
    })
    .max_decoding_message_size(LARGEST_REQUEST);
    let gate = gate::Gate::open();
    let control = control::Control { forward: forward.clone(), gate: gate.clone() };
    let forward = ForwardServer::new(forward::Forward { handle: forward })
        .max_decoding_message_size(LARGEST_REQUEST);
    Server::builder()
        .add_service(gate.guards(served))
        .add_service(gate.guards(QueueServer::new(queue::Queue { store: messages })))
        .add_service(gate.guards(forward))
        .add_service(gate.guards(HistoryServer::new(history::History { store: hadr })))
        .add_service(gate.guards(TrafficServer::new(traffic)))
        .add_service(ControlServer::new(control))
}

async fn asked<S, T, E>(
    store: &S,
    ask: impl FnOnce(&S) -> Result<T, E> + Send + 'static,
) -> Result<T, Status>
where
    S: Clone + Send + 'static,
    T: Send + 'static,
    E: Into<store::Error>,
{
    urf::service::asked(store, status::of_store, |store| ask(store).map_err(Into::into)).await
}
