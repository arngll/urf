// SPDX-License-Identifier: ISC

use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use messages_api::v1;
use messages_api::v1::history_client::HistoryClient;
use tonic::Status;
use tonic::transport::Channel;
use urf::calls::Calls;
use urf::store::StoreError;
use urf::types::fwd_history::{DestinationHistory, Outcome};
use urf::types::station;

use crate::wire;

/// Default staleness threshold for discarding old HADR entries.
pub const STALE_AFTER: SignedDuration = SignedDuration::from_hours(30 * 24);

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

    pub fn record_fwd(
        &self,
        dst: &str,
        partner: &station::Id,
        outcome: Outcome,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        let request = v1::RecordRequest {
            dst: dst.to_owned(),
            partner: partner.to_string(),
            now: Some(wire::timestamp(now)),
            outcome: Some(wire::outcome(outcome)),
        };
        self.history(|mut client| async move { client.record(request).await }).map(drop)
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

    pub fn discard_stale(&self, now: Timestamp, stale: SignedDuration) -> Result<(), StoreError> {
        let request = v1::DiscardStaleRequest {
            now: Some(wire::timestamp(now)),
            age: Some(wire::age(stale)),
        };
        self.history(|mut client| async move { client.discard_stale(request).await }).map(drop)
    }

    pub fn select_partner(
        &self,
        dst: &str,
        now: Timestamp,
        reselect: Duration,
    ) -> Result<Option<station::Id>, StoreError> {
        let request = v1::SelectPartnerRequest {
            dst: dst.to_owned(),
            now: Some(wire::timestamp(now)),
            reselect: Some(urf::wire::span(reselect)),
        };
        let reply =
            self.history(|mut client| async move { client.select_partner(request).await })?;
        let partner = reply.partner.map(|partner| wire::read_partner("partner", &partner));
        wire::replied(partner.transpose())
    }

    pub fn destinations(&self) -> Result<Vec<DestinationHistory>, StoreError> {
        let request = v1::HistoryListRequest {};
        let reply = self.history(|mut client| async move { client.list(request).await })?;
        wire::replied(reply.destinations.into_iter().map(wire::read_history).collect())
    }
}
