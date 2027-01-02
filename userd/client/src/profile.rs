// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use tonic::transport::Channel;
use urf::calls::{Calls, Service};
use urf::station;
use urf::time;
use urf_mail::message;
use user_api::v1;
use user_api::v1::profiles_client::ProfilesClient;

use crate::{Error, WriteError, wire, wp};

#[cfg(any(test, feature = "test-util"))]
pub mod testing;
mod user;

pub use user::{Change, Known, Profile, Query, Said, Source};

#[derive(Clone)]
pub struct Handle {
    calls: Calls,
    profiles: Service<ProfilesClient<Channel>, Error>,
}

impl Handle {
    pub(crate) fn new(calls: Calls) -> Self {
        let client = ProfilesClient::new(calls.channel()).max_decoding_message_size(usize::MAX);
        Self { profiles: Service::new(calls.clone(), client, Error::Call), calls }
    }

    pub fn white_pages(&self) -> wp::Handle {
        wp::Handle::new(self.calls.clone())
    }

    pub async fn change(
        &self,
        operator: &station::Callsign,
        change: &Change,
    ) -> Result<(), WriteError> {
        let request = wire::change(operator, change);
        self.profiles.ask(|mut client| async move { client.change(request).await }).await?;
        Ok(())
    }

    pub async fn record_login(
        &self,
        operator: &station::Callsign,
        now: Timestamp,
    ) -> Result<(), Error> {
        let request = v1::RecordLoginRequest {
            callsign: operator.to_string(),
            now: Some(time::wire_timestamp(now)),
        };
        self.profiles
            .ask(|mut client| async move { client.record_login(request).await })
            .await
            .map(drop)
    }

    pub async fn get(&self, operator: &station::Callsign) -> Result<Option<Profile>, Error> {
        let request = v1::GetProfileRequest { callsign: operator.to_string() };
        let reply =
            self.profiles.ask(|mut client| async move { client.get(request).await }).await?;
        reply.profile.map(wire::read_profile).transpose().map_err(Error::Malformed)
    }

    pub async fn profile_count(&self) -> Result<usize, Error> {
        let request = v1::CountProfilesRequest {};
        let reply =
            self.profiles.ask(|mut client| async move { client.count(request).await }).await?;
        wire::read_count("count", reply.count).map_err(Error::Malformed)
    }

    pub async fn all_profiles(&self) -> Result<Vec<Profile>, Error> {
        let request = v1::ListProfilesRequest {};
        let reply =
            self.profiles.ask(|mut client| async move { client.list(request).await }).await?;
        let profiles: Result<_, _> = reply.profiles.into_iter().map(wire::read_profile).collect();
        profiles.map_err(Error::Malformed)
    }

    pub async fn known(&self, operator: &station::Callsign) -> Result<Option<Known>, Error> {
        let request = v1::FindKnownRequest { callsign: operator.to_string() };
        let reply =
            self.profiles.ask(|mut client| async move { client.find_known(request).await }).await?;
        reply.known.map(wire::read_known).transpose().map_err(Error::Malformed)
    }

    pub async fn home_address(
        &self,
        operator: &station::Callsign,
    ) -> Result<Option<Said<message::At>>, Error> {
        Ok(self.known(operator).await?.and_then(Known::home_address))
    }

    pub async fn known_by(&self, query: &Query) -> Result<Vec<Known>, Error> {
        let request = v1::KnownByRequest { query: Some(wire::query(query)) };
        let reply =
            self.profiles.ask(|mut client| async move { client.known_by(request).await }).await?;
        let known: Result<_, _> = reply.known.into_iter().map(wire::read_known).collect();
        known.map_err(Error::Malformed)
    }
}
