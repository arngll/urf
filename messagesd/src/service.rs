// SPDX-License-Identifier: ISC

use messages_api::v1::history_server::HistoryServer;
use messages_api::v1::messages_server::MessagesServer;
use messages_api::v1::queue_server::QueueServer;
use messagesd_client::{LARGEST, wire};
use tonic::Status;
use tonic::transport::Server;
use tonic::transport::server::Router;
use urf::store::StoreError;
use urf::wire::Malformed;

use crate::store::Stores;

mod history;
mod messages;
mod queue;

#[cfg(test)]
mod tests;

const LARGEST_REQUEST: usize = LARGEST + 1024 * 1024;

pub fn router(stores: Stores) -> Router {
    let Stores { messages, hadr } = stores;
    let served = MessagesServer::new(messages::Messages { store: messages.clone() })
        .max_decoding_message_size(LARGEST_REQUEST);
    Server::builder()
        .add_service(served)
        .add_service(QueueServer::new(queue::Queue { store: messages }))
        .add_service(HistoryServer::new(history::History { store: hadr }))
}

fn well_formed<T>(read: Result<T, Malformed>) -> Result<T, Status> {
    read.map_err(|malformed| Status::invalid_argument(malformed.to_string()))
}

async fn asked<S, T>(
    store: &S,
    ask: impl FnOnce(&S) -> Result<T, StoreError> + Send + 'static,
) -> Result<T, Status>
where
    S: Clone + Send + 'static,
    T: Send + 'static,
{
    let store = store.clone();
    match tokio::task::spawn_blocking(move || ask(&store)).await {
        Ok(answered) => answered.map_err(|e| {
            log::debug!("refused: {e}");
            wire::refusal(&e)
        }),
        Err(e) => Err(Status::internal(e.to_string())),
    }
}
