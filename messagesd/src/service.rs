// SPDX-License-Identifier: ISC

use std::sync::Arc;

use messages_api::v1::control_server::ControlServer;
use messages_api::v1::forward_server::ForwardServer;
use messages_api::v1::history_server::HistoryServer;
use messages_api::v1::messages_server::MessagesServer;
use messages_api::v1::queue_server::QueueServer;
use messagesd_client::Error;
use messagesd_client::delivery::Accepted;
use messagesd_client::forward::{Handle, Rejection};
use messagesd_client::{LARGEST, wire};
use tonic::Status;
use tonic::transport::Server;
use tonic::transport::server::Router;
use urf::mail::message;
use urf::service::well_formed;
use urf::time::Clock;
use urf_mail::Delivery;

use crate::delivery::Rules;
use crate::store::{self, Stores};

mod control;
mod forward;
mod gate;
mod history;
mod messages;
mod queue;

#[cfg(test)]
mod tests;

const LARGEST_REQUEST: usize = LARGEST + 1024 * 1024;

#[derive(Clone)]
pub(crate) struct Taking {
    pub(crate) store: store::message::Handle,
    pub(crate) rules: Arc<Rules>,
    pub(crate) isp_gateway: bool,
    pub(crate) clock: Clock,
}

impl Taking {
    fn accept(&self, delivery: &Delivery) -> Result<Accepted, Rejection> {
        if !self.isp_gateway && matches!(delivery.dst, message::Destination::Email(_)) {
            return Err(Rejection::NoGateway);
        }
        self.rules.accept(&self.store, delivery, None, self.clock.now())
    }
}

pub(crate) fn router(stores: Stores, taking: Taking, forward: Handle) -> Router {
    let Stores { messages, hadr } = stores;
    let served = MessagesServer::new(messages::Messages { store: messages.clone(), taking })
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
        .add_service(ControlServer::new(control))
}

async fn asked<S, T, E>(
    store: &S,
    ask: impl FnOnce(&S) -> Result<T, E> + Send + 'static,
) -> Result<T, Status>
where
    S: Clone + Send + 'static,
    T: Send + 'static,
    E: Into<Error>,
{
    urf::service::asked(store, wire::refusal, |store| ask(store).map_err(Into::into)).await
}
