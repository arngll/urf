// SPDX-License-Identifier: ISC

use messages_api::v1;
use messages_api::v1::control_server::ControlServer;
use messages_api::v1::forward_server::ForwardServer;
use messages_api::v1::history_server::HistoryServer;
use messages_api::v1::messages_server::MessagesServer;
use messages_api::v1::queue_server::QueueServer;
use messages_api::v1::traffic_server::TrafficServer;
use messagesd_client::LARGEST;
use messagesd_client::delivery::Accepted;
use messagesd_client::wire;
use tonic::Status;
use tonic::transport::Server;
use tonic::transport::server::Router;
use urf::service::well_formed;
use urf::time::Clock;
use urf_mail::Delivery;

use crate::delivery::Rejection;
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

pub(crate) fn router(stores: Stores, clock: Clock, forward: Handle) -> Router {
    let Stores { messages, hadr } = stores;
    let traffic = traffic::Traffic { store: messages.clone(), clock: clock.clone() };
    let served = MessagesServer::new(messages::Messages {
        store: messages.clone(),
        clock,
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

fn read_delivery(delivery: Option<v1::Delivery>) -> Result<Delivery, Status> {
    let delivery = well_formed(wire::forward::read_delivery(delivery))?;
    wire::forward::within_largest(&delivery).map_err(|e| wire::refusal(&e))?;
    Ok(delivery)
}

fn verdict(taken: Result<Accepted, Rejection>) -> Result<v1::Verdict, Status> {
    match taken {
        Ok(accepted) => Ok(wire::forward::accepted(accepted)),
        Err(rejection) => wire::forward::rejected(rejection).map_err(|e| status::of_store(&e)),
    }
}
