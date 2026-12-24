// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use tonic::Status;
use tonic::transport::Channel;
use urf::calls::Calls;
use urf::store::StoreError;
use urf::types::user::{Known, Profile, Query};
use urf::types::{message, station};
use user_api::v1;
use user_api::v1::profiles_client::ProfilesClient;

use crate::{wire, wp};

#[derive(Clone)]
pub struct Handle {
    calls: Calls,
}

impl Handle {
    pub(crate) fn new(calls: Calls) -> Self {
        Self { calls }
    }

    fn profiles<T, F>(
        &self,
        call: impl FnOnce(ProfilesClient<Channel>) -> F,
    ) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: Future<Output = Result<tonic::Response<T>, Status>> + Send + 'static,
    {
        let client =
            ProfilesClient::new(self.calls.channel()).max_decoding_message_size(usize::MAX);
        self.calls
            .run(call(client))
            .map_err(|error| wire::failed(&error))
            .map(tonic::Response::into_inner)
    }

    pub fn white_pages(&self) -> wp::Handle {
        wp::Handle::new(self.calls.clone())
    }

    pub fn put(&self, profile: &Profile) -> Result<(), StoreError> {
        let request = v1::PutProfileRequest { profile: Some(wire::profile(profile)) };
        self.profiles(|mut client| async move { client.put(request).await }).map(drop)
    }

    pub fn get_or_create(
        &self,
        operator: &station::Callsign,
        now: Timestamp,
    ) -> Result<Profile, StoreError> {
        let request = v1::GetOrCreateProfileRequest {
            callsign: operator.to_string(),
            now: Some(wire::timestamp(now)),
        };
        let reply =
            self.profiles(|mut client| async move { client.get_or_create(request).await })?;
        wire::required_profile(reply.profile).map_err(|malformed| wire::unreadable(&malformed))
    }

    pub fn record_login(
        &self,
        operator: &station::Callsign,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        let request = v1::RecordLoginRequest {
            callsign: operator.to_string(),
            now: Some(wire::timestamp(now)),
        };
        self.profiles(|mut client| async move { client.record_login(request).await }).map(drop)
    }

    pub fn get(&self, operator: &station::Callsign) -> Result<Option<Profile>, StoreError> {
        let request = v1::GetProfileRequest { callsign: operator.to_string() };
        let reply = self.profiles(|mut client| async move { client.get(request).await })?;
        reply
            .profile
            .map(wire::read_profile)
            .transpose()
            .map_err(|malformed| wire::unreadable(&malformed))
    }

    pub fn profile_count(&self) -> Result<usize, StoreError> {
        let request = v1::CountProfilesRequest {};
        let reply = self.profiles(|mut client| async move { client.count(request).await })?;
        wire::read_count("count", reply.count).map_err(|malformed| wire::unreadable(&malformed))
    }

    pub fn all_profiles(&self) -> Result<Vec<Profile>, StoreError> {
        let request = v1::ListProfilesRequest {};
        let reply = self.profiles(|mut client| async move { client.list(request).await })?;
        let profiles: Result<_, _> = reply.profiles.into_iter().map(wire::read_profile).collect();
        profiles.map_err(|malformed| wire::unreadable(&malformed))
    }

    pub fn lookup_homebbs(
        &self,
        operator: &station::Callsign,
    ) -> Result<Option<message::At>, StoreError> {
        Ok(self.get(operator)?.and_then(|profile| profile.homebbs))
    }

    pub fn known_by(&self, query: &Query) -> Result<Vec<Known>, StoreError> {
        let request = v1::KnownByRequest { query: Some(wire::query(query)) };
        let reply = self.profiles(|mut client| async move { client.known_by(request).await })?;
        let known: Result<_, _> = reply.known.into_iter().map(wire::read_known).collect();
        known.map_err(|malformed| wire::unreadable(&malformed))
    }
}
