// SPDX-License-Identifier: ISC

use tonic::Status;
use tonic::transport::Server;
use tonic::transport::server::Router;
use urf::service::well_formed;
use urf::station;
use urf::time::Clock;
use urf_store::StoreError;
use user_api::v1;
use user_api::v1::accounts_server::AccountsServer;
use user_api::v1::profiles_server::ProfilesServer;
use user_api::v1::sessions_server::SessionsServer;
use user_api::v1::white_pages_server::WhitePagesServer;
use userd_client::wire;

use crate::identity::{Local, Params};
use crate::sessions::Sessions;
use crate::store::{Stores, profile};
use crate::table::Table;

mod accounts;
mod profiles;
mod white_pages;

#[cfg(test)]
mod tests;

pub fn router(stores: Stores, password_hash: Params, clock: Clock) -> Router {
    router_over(Local::new(stores.identity.clone()), stores, password_hash, clock)
}

pub(crate) fn router_over(
    identity: Local,
    stores: Stores,
    password_hash: Params,
    clock: Clock,
) -> Router {
    let Stores { identity: _, profiles, wp, numbers } = stores;
    let accounts = accounts_over(identity, password_hash, clock.clone());
    let profiles = profiles_over(profiles, clock);
    Server::builder()
        .add_service(SessionsServer::new(Sessions { table: Table::spawn(numbers) }))
        .add_service(accounts)
        .add_service(profiles)
        .add_service(WhitePagesServer::new(white_pages::WhitePages { store: wp }))
}

pub(crate) fn accounts_over(
    identity: Local,
    password_hash: Params,
    clock: Clock,
) -> AccountsServer<impl v1::accounts_server::Accounts> {
    AccountsServer::new(accounts::Accounts { identity, password_hash, clock })
}

pub(crate) fn profiles_over(
    store: profile::Handle,
    clock: Clock,
) -> ProfilesServer<impl v1::profiles_server::Profiles> {
    ProfilesServer::new(profiles::Profiles { store, clock })
}

fn callsign(text: &str) -> Result<station::Callsign, Status> {
    well_formed(wire::read_callsign("callsign", text))
}

async fn asked<S, T>(
    store: &S,
    ask: impl FnOnce(&S) -> Result<T, StoreError> + Send + 'static,
) -> Result<T, Status>
where
    S: Clone + Send + 'static,
    T: Send + 'static,
{
    urf::service::asked(store, |e| Status::internal(e.to_string()), ask).await
}
