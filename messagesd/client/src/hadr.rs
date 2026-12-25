// SPDX-License-Identifier: ISC

use messages_api::v1;
use messages_api::v1::history_client::HistoryClient;
use tonic::transport::Channel;
use urf::calls::{Calls, Service};
use urf::station;
use urf::store::StoreError;

use crate::fwd_history::DestinationHistory;
use crate::wire;

#[derive(Clone)]
pub struct Handle {
    history: Service<HistoryClient<Channel>>,
}

impl Handle {
    pub(crate) fn new(calls: Calls) -> Self {
        let client = HistoryClient::new(calls.channel()).max_decoding_message_size(usize::MAX);
        Self { history: Service::new(calls, client, wire::store_failure) }
    }

    pub async fn update_hops(
        &self,
        dst: &str,
        partner: &station::Id,
        hops: u8,
    ) -> Result<(), StoreError> {
        let request = v1::SetHopsRequest {
            dst: dst.to_owned(),
            partner: partner.to_string(),
            hops: u32::from(hops),
        };
        self.history.ask(|mut client| async move { client.set_hops(request).await }).await.map(drop)
    }

    pub async fn destinations(&self) -> Result<Vec<DestinationHistory>, StoreError> {
        let request = v1::HistoryListRequest {};
        let reply =
            self.history.ask(|mut client| async move { client.list(request).await }).await?;
        let destinations = reply.destinations.into_iter().map(wire::read_history);
        destinations.collect::<Result<_, _>>().map_err(|error| wire::malformed(&error))
    }
}
