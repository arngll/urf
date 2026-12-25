// SPDX-License-Identifier: ISC

use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Arc;

use rand::SeedableRng;
use rand::rngs::StdRng;
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tonic::transport::Server;
use tonic::transport::server::Router;
use urf::mail::user::testing::NOW;
use urf::stationd::testing::serving::{self, Listening};
use urf::time::Clock;
use user_api::v1::accounts_server::{Accounts, AccountsServer};
use userd_client::Client;
use userd_client::auth::AuthService;
use userd_client::sessions::Sessions;

mod withholding;

use crate::identity::{Local, Params};
use crate::store::Stores;
use withholding::Withholding;

pub fn password_hash() -> Params {
    Params::new(8, 1, 1, None).expect("the least work factor")
}

fn clock() -> Clock {
    Clock::fixed(NOW)
}

fn opened(storage: &Path) -> Stores {
    Stores::open(storage).expect("the stores")
}

fn in_memory() -> Stores {
    opened(Path::new(":memory:"))
}

pub fn router() -> Router {
    crate::router(in_memory(), password_hash(), clock())
}

pub fn sessions() -> Sessions {
    let (ours, theirs) = tokio::net::UnixStream::pair().expect("a socket pair");
    let incoming = tokio_stream::once(Ok::<_, std::io::Error>(ours)).chain(tokio_stream::pending());
    tokio::spawn(router().serve_with_incoming(incoming));
    Sessions::over(urf::dial::over(theirs))
}

pub struct Served {
    pub client: Client,
    pub stores: Stores,
}

pub fn served() -> Served {
    let stores = in_memory();
    Served { client: client_of(stores.clone(), rand::make_rng()), stores }
}

pub fn seeded(seed: u64) -> Client {
    client_of(in_memory(), StdRng::seed_from_u64(seed))
}

pub struct Simulated {
    pub client: Client,
    pub auth: AuthService,
}

pub fn simulated(seed: u64) -> Simulated {
    let stores = in_memory();
    let identity = Local::with_rng(stores.identity.clone(), StdRng::seed_from_u64(seed));
    let (ours, theirs) = tokio::net::UnixStream::pair().expect("a socket pair");
    let incoming = tokio_stream::once(Ok::<_, std::io::Error>(ours)).chain(tokio_stream::pending());
    let router =
        crate::service::router_over(identity.clone(), stores.clone(), password_hash(), clock());
    tokio::spawn(router.serve_with_incoming(incoming));
    Simulated {
        client: Client::over(serve(identity, stores)).expect("a client over the socket"),
        auth: AuthService::on_this_runtime(urf::dial::over(theirs)),
    }
}

fn client_of(stores: Stores, rng: StdRng) -> Client {
    let identity = Local::with_rng(stores.identity.clone(), rng);
    Client::over(serve(identity, stores)).expect("a client over the socket")
}

pub fn socket() -> UnixStream {
    let stores = in_memory();
    serve(Local::with_rng(stores.identity.clone(), rand::make_rng()), stores)
}

fn serve(identity: Local, stores: Stores) -> UnixStream {
    serving::over_a_pair("userd", move || {
        crate::service::router_over(identity, stores, password_hash(), clock())
    })
}

pub fn listening(listener: UnixListener, storage: &Path) -> Listening {
    let stores = opened(storage);
    Listening::on("userd", listener, move || crate::router(stores, password_hash(), clock()))
}

fn accounts_withholding(
    withheld: &'static [&'static str],
) -> (Withholding<AccountsServer<impl Accounts>>, mpsc::UnboundedReceiver<String>) {
    let (asking, asked) = mpsc::unbounded_channel();
    let service = crate::service::accounts_over(Local::new(in_memory().identity), password_hash());
    (Withholding { service, withheld, asking }, asked)
}

pub fn withholding(
    listener: UnixListener,
    withheld: &'static [&'static str],
) -> (Listening, mpsc::UnboundedReceiver<String>) {
    let (accounts, asked) = accounts_withholding(withheld);
    let listening =
        Listening::on("userd", listener, move || Server::builder().add_service(accounts));
    (listening, asked)
}

pub fn client_withholding(
    withheld: &'static [&'static str],
) -> (Client, mpsc::UnboundedReceiver<String>) {
    let (accounts, asked) = accounts_withholding(withheld);
    let socket = serving::over_a_pair("userd", move || Server::builder().add_service(accounts));
    (Client::over(socket).expect("a client over the socket"), asked)
}

pub struct TestStation {
    pub my_id: urf::station::Id,
    pub config: Arc<urf::config::Config>,
    pub users: Client,
    pub mheard: urf::store::mheard::Handle,
}

pub fn spawn_station() -> (TestStation, tokio_util::sync::CancellationToken) {
    spawn_station_with_config(urf::config::testing::config())
}

pub fn spawn_station_with_config(
    config: urf::config::Config,
) -> (TestStation, tokio_util::sync::CancellationToken) {
    let station = TestStation {
        my_id: config.station.id,
        mheard: urf::store::mheard::Handle::open_for(&config).expect("the heard list"),
        users: served().client,
        config: Arc::new(config),
    };
    (station, tokio_util::sync::CancellationToken::new())
}
