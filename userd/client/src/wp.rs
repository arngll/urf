// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use tonic::transport::Channel;
use urf::calls::{Calls, Service};
use urf::mail::message;
use urf::mail::wp::{Record, Type, UpdateInfo};
use urf::station;
use urf::store::StoreError;
use urf::time;
use user_api::v1;
use user_api::v1::white_pages_client::WhitePagesClient;

use crate::wire;

#[derive(Clone)]
pub struct Handle {
    white_pages: Service<WhitePagesClient<Channel>>,
}

impl Handle {
    pub(crate) fn new(calls: Calls) -> Self {
        let client = WhitePagesClient::new(calls.channel()).max_decoding_message_size(usize::MAX);
        Self { white_pages: Service::new(calls, client, wire::failed) }
    }

    pub fn update(
        &self,
        call: &station::Callsign,
        authority: Type,
        info: &UpdateInfo,
        at: Timestamp,
    ) -> Result<bool, StoreError> {
        let request = wire::update(call, authority, info, at);
        let reply =
            self.white_pages.run(|mut client| async move { client.update(request).await })?;
        Ok(reply.accepted)
    }

    pub fn clear_changed(&self) -> Result<(), StoreError> {
        let request = v1::ClearChangedRequest {};
        self.white_pages
            .run(|mut client| async move { client.clear_changed(request).await })
            .map(drop)
    }

    pub fn housekeeping(&self, now: Timestamp) -> Result<(), StoreError> {
        let request = v1::PromoteRequest { now: Some(time::wire_timestamp(now)) };
        self.white_pages.run(|mut client| async move { client.promote(request).await }).map(drop)
    }

    pub fn lookup(&self, call: &station::Callsign) -> Result<Option<Record>, StoreError> {
        let request = v1::LookUpRequest { callsign: call.to_string() };
        let reply =
            self.white_pages.run(|mut client| async move { client.look_up(request).await })?;
        reply
            .record
            .map(wire::read_record)
            .transpose()
            .map_err(|malformed| wire::unreadable(&malformed))
    }

    pub fn lookup_homebbs(
        &self,
        call: &station::Callsign,
    ) -> Result<Option<message::At>, StoreError> {
        Ok(self.lookup(call)?.and_then(|record| record.homebbs().cloned()))
    }

    pub fn record_count(&self) -> Result<usize, StoreError> {
        let request = v1::CountRecordsRequest {};
        let reply =
            self.white_pages.run(|mut client| async move { client.count(request).await })?;
        wire::read_count("count", reply.count).map_err(|malformed| wire::unreadable(&malformed))
    }

    pub fn all_records(&self) -> Result<Vec<Record>, StoreError> {
        let request = v1::ListRecordsRequest {};
        let reply = self.white_pages.run(|mut client| async move { client.list(request).await })?;
        let records: Result<_, _> = reply.records.into_iter().map(wire::read_record).collect();
        records.map_err(|malformed| wire::unreadable(&malformed))
    }
}
