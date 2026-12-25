// SPDX-License-Identifier: ISC

use tonic::{Request, Response, Status};
use urf::packet::wire::moment;
use urf::service::well_formed;
use urf::time::Clock;
use user_api::v1;
use userd_client::wire;

use super::{asked, callsign};
use crate::store::profile::Handle;

pub(super) struct Profiles {
    pub(super) store: Handle,
    pub(super) clock: Clock,
}

#[tonic::async_trait]
impl v1::profiles_server::Profiles for Profiles {
    async fn get(
        &self,
        request: Request<v1::GetProfileRequest>,
    ) -> Result<Response<v1::GetProfileReply>, Status> {
        let operator = callsign(&request.into_inner().callsign)?;
        let profile = asked(&self.store, move |store| store.get(&operator)).await?;
        Ok(Response::new(v1::GetProfileReply { profile: profile.as_ref().map(wire::profile) }))
    }

    async fn change(
        &self,
        request: Request<v1::ChangeProfileRequest>,
    ) -> Result<Response<v1::ChangeProfileReply>, Status> {
        let request = request.into_inner();
        let operator = callsign(&request.callsign)?;
        let change = well_formed(wire::read_change(request))?;
        let now = self.clock.now();
        asked(&self.store, move |store| store.change(&operator, change, now)).await?;
        Ok(Response::new(v1::ChangeProfileReply {}))
    }

    async fn record_login(
        &self,
        request: Request<v1::RecordLoginRequest>,
    ) -> Result<Response<v1::RecordLoginReply>, Status> {
        let v1::RecordLoginRequest { callsign: operator, now } = request.into_inner();
        let operator = callsign(&operator)?;
        let now = well_formed(moment("now", now))?;
        asked(&self.store, move |store| store.record_login(&operator, now)).await?;
        Ok(Response::new(v1::RecordLoginReply {}))
    }

    async fn list(
        &self,
        _: Request<v1::ListProfilesRequest>,
    ) -> Result<Response<v1::ListProfilesReply>, Status> {
        let profiles = asked(&self.store, Handle::all_profiles).await?;
        let profiles = profiles.iter().map(wire::profile).collect();
        Ok(Response::new(v1::ListProfilesReply { profiles }))
    }

    async fn count(
        &self,
        _: Request<v1::CountProfilesRequest>,
    ) -> Result<Response<v1::CountProfilesReply>, Status> {
        let count = asked(&self.store, Handle::profile_count).await?;
        Ok(Response::new(v1::CountProfilesReply { count: wire::count(count) }))
    }

    async fn find_known(
        &self,
        request: Request<v1::FindKnownRequest>,
    ) -> Result<Response<v1::FindKnownReply>, Status> {
        let operator = callsign(&request.into_inner().callsign)?;
        let known = asked(&self.store, move |store| store.known(&operator)).await?;
        Ok(Response::new(v1::FindKnownReply { known: known.as_ref().map(wire::known) }))
    }

    async fn known_by(
        &self,
        request: Request<v1::KnownByRequest>,
    ) -> Result<Response<v1::KnownByReply>, Status> {
        let query = well_formed(wire::read_query(request.into_inner().query))?;
        let known = asked(&self.store, move |store| store.known_by(&query)).await?;
        Ok(Response::new(v1::KnownByReply { known: known.iter().map(wire::known).collect() }))
    }
}
