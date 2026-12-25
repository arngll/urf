// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use tonic::transport::Channel;
use urf::calls::{Calls, Service};
use urf::station;
use urf::store::StoreError;
use urf::time;
use urf_mail::message;
use user_api::v1;
use user_api::v1::white_pages_client::WhitePagesClient;

use crate::wire;

mod record;

pub use record::{Record, Type, UpdateInfo, callsign};

#[derive(Clone)]
pub struct Handle {
    white_pages: Service<WhitePagesClient<Channel>>,
}

impl Handle {
    pub(crate) fn new(calls: Calls) -> Self {
        let client = WhitePagesClient::new(calls.channel()).max_decoding_message_size(usize::MAX);
        Self { white_pages: Service::new(calls, client, wire::failed) }
    }

    pub async fn update(
        &self,
        call: &station::Callsign,
        authority: Type,
        info: &UpdateInfo,
        at: Timestamp,
    ) -> Result<bool, StoreError> {
        let request = wire::update(call, authority, info, at);
        let reply =
            self.white_pages.ask(|mut client| async move { client.update(request).await }).await?;
        Ok(reply.accepted)
    }

    pub async fn clear_changed(&self, said: &[Record]) -> Result<(), StoreError> {
        let request = v1::ClearChangedRequest { said: said.iter().map(wire::record).collect() };
        self.white_pages
            .ask(|mut client| async move { client.clear_changed(request).await })
            .await
            .map(drop)
    }

    pub async fn housekeeping(&self, now: Timestamp) -> Result<(), StoreError> {
        let request = v1::PromoteRequest { now: Some(time::wire_timestamp(now)) };
        self.white_pages
            .ask(|mut client| async move { client.promote(request).await })
            .await
            .map(drop)
    }

    pub async fn lookup(&self, call: &station::Callsign) -> Result<Option<Record>, StoreError> {
        let request = v1::LookUpRequest { callsign: call.to_string() };
        let reply =
            self.white_pages.ask(|mut client| async move { client.look_up(request).await }).await?;
        reply
            .record
            .map(wire::read_record)
            .transpose()
            .map_err(|malformed| wire::unreadable(&malformed))
    }

    pub async fn lookup_homebbs(
        &self,
        call: &station::Callsign,
    ) -> Result<Option<message::At>, StoreError> {
        Ok(self.lookup(call).await?.and_then(|record| record.homebbs().cloned()))
    }

    pub async fn record_count(&self) -> Result<usize, StoreError> {
        let request = v1::CountRecordsRequest {};
        let reply =
            self.white_pages.ask(|mut client| async move { client.count(request).await }).await?;
        wire::read_count("count", reply.count).map_err(|malformed| wire::unreadable(&malformed))
    }

    pub async fn all_records(&self) -> Result<Vec<Record>, StoreError> {
        let request = v1::ListRecordsRequest {};
        let reply =
            self.white_pages.ask(|mut client| async move { client.list(request).await }).await?;
        let records: Result<_, _> = reply.records.into_iter().map(wire::read_record).collect();
        records.map_err(|malformed| wire::unreadable(&malformed))
    }
}
