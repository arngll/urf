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
use urf::stationd::testing::serving::{self, Listening};
use urf::time::Clock;
use user_api::v1::accounts_server::{Accounts, AccountsServer};
use userd_client::Client;
use userd_client::profile::testing::NOW;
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

fn client_of(stores: Stores, rng: StdRng) -> Client {
    let identity = Local::with_rng(stores.identity.clone(), rng);
    let router = crate::service::router_over(identity, stores, password_hash(), clock());
    client_over(serving::on_this_runtime(router))
}

fn client_over(socket: UnixStream) -> Client {
    Client::over(socket).expect("a client over the socket")
}

pub fn socket() -> UnixStream {
    serving::over_a_pair("userd", router)
}

pub fn listening(listener: UnixListener, storage: &Path) -> Listening {
    let stores = opened(storage);
    Listening::on("userd", listener, move || crate::router(stores, password_hash(), clock()))
}

fn accounts_withholding(
    identity: Local,
    withheld: &'static [&'static str],
) -> (Withholding<AccountsServer<impl Accounts>>, mpsc::UnboundedReceiver<String>) {
    let (asking, asked) = mpsc::unbounded_channel();
    let service = crate::service::accounts_over(identity, password_hash(), clock());
    (Withholding { service, withheld, asking }, asked)
}

pub fn withholding(
    listener: UnixListener,
    withheld: &'static [&'static str],
) -> (Listening, mpsc::UnboundedReceiver<String>) {
    let identity = Local::new(in_memory().identity);
    let (accounts, asked) = accounts_withholding(identity, withheld);
    let listening =
        Listening::on("userd", listener, move || Server::builder().add_service(accounts));
    (listening, asked)
}

pub fn client_withholding(
    withheld: &'static [&'static str],
) -> (Client, mpsc::UnboundedReceiver<String>) {
    let (Served { client, .. }, asked) = serving_withholding(withheld);
    (client, asked)
}

pub fn served_withholding(withheld: &'static [&'static str]) -> Served {
    let (served, _asked) = serving_withholding(withheld);
    served
}

fn serving_withholding(
    withheld: &'static [&'static str],
) -> (Served, mpsc::UnboundedReceiver<String>) {
    let stores = in_memory();
    let (accounts, asked) = accounts_withholding(Local::new(stores.identity.clone()), withheld);
    let router = Server::builder().add_service(accounts);
    (Served { client: client_over(serving::on_this_runtime(router)), stores }, asked)
}

pub struct TestStation {
    pub my_id: urf::station::Id,
    pub config: Arc<urf_config::Config>,
    pub users: Client,
    pub mheard: urf::store::mheard::Handle,
}

pub fn spawn_station() -> (TestStation, tokio_util::sync::CancellationToken) {
    spawn_station_with_config(urf_config::testing::config())
}

pub fn spawn_station_with_config(
    config: urf_config::Config,
) -> (TestStation, tokio_util::sync::CancellationToken) {
    let station = TestStation {
        my_id: config.station.id,
        mheard: urf::store::mheard::Handle::open_in(
            &config.storage.sqlite_data_dir,
            config.heard().map(|heard| heard.keep),
        )
        .expect("the heard list"),
        users: served().client,
        config: Arc::new(config),
    };
    (station, tokio_util::sync::CancellationToken::new())
}
