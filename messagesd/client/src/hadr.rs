// SPDX-License-Identifier: ISC

use messages_api::v1;
use messages_api::v1::history_client::HistoryClient;
use tonic::Status;
use tonic::transport::Channel;
use urf::calls::Calls;
use urf::store::StoreError;
use urf::types::fwd_history::DestinationHistory;
use urf::types::station;

use crate::wire;

#[derive(Clone)]
pub struct Handle {
    calls: Calls,
}

impl Handle {
    pub(crate) fn new(calls: Calls) -> Self {
        Self { calls }
    }

    fn history<T, F>(&self, call: impl FnOnce(HistoryClient<Channel>) -> F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: Future<Output = Result<tonic::Response<T>, Status>> + Send + 'static,
    {
        let client = HistoryClient::new(self.calls.channel()).max_decoding_message_size(usize::MAX);
        self.calls
            .run(call(client))
            .map_err(|error| wire::failed(&error))
            .map(tonic::Response::into_inner)
    }

    pub fn update_hops(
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
        self.history(|mut client| async move { client.set_hops(request).await }).map(drop)
    }

    pub fn destinations(&self) -> Result<Vec<DestinationHistory>, StoreError> {
        let request = v1::HistoryListRequest {};
        let reply = self.history(|mut client| async move { client.list(request).await })?;
        wire::replied(reply.destinations.into_iter().map(wire::read_history).collect())
    }
}
