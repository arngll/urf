// SPDX-License-Identifier: ISC

use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::{BoxFuture, FutureExt};
use messagesd_client::Client;
use tokio_util::sync::CancellationToken;
use tonic::transport::server::Router;
use urf::dial::Address;
use urf::station;
use urf::station::testing::id;
use urf::stationd::testing::serving::{self, Listening};
use urf::time::Clock;
#[cfg(test)]
use urf_config::ForwardRemoteConfig;
use urf_config::MailConfig;
use urf_mail::message;
use urf_mail::message::testing::NOW;
use userd_client::sessions::Sessions;

use crate::calls::{Ended, Program};
#[cfg(test)]
use crate::forwarding::Forwarding;
use crate::store::Stores;
use crate::{Station, forward, service};

#[derive(Clone)]
pub struct Served {
    pub client: Client,
    pub stores: Stores,
}

pub struct Unserved {
    pub client: Client,
    socket: UnixStream,
}

pub fn unserved() -> Unserved {
    let (socket, theirs) = UnixStream::pair().expect("a socket pair");
    Unserved { client: Client::over(theirs).expect("a client over the socket"), socket }
}

impl Unserved {
    pub fn serve(self, stores: Stores, station: Station) -> Served {
        serving::over(self.socket, router_on_this_runtime(stores.clone(), station));
        Served { client: self.client, stores }
    }
}

#[derive(Default)]
pub struct Started(Mutex<Vec<station::Id>>);

impl Started {
    pub fn partners(&self) -> Vec<station::Id> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

#[tonic::async_trait]
impl Program for Started {
    async fn start(
        &self,
        partner: &station::Id,
        stopping: CancellationToken,
    ) -> std::io::Result<BoxFuture<'static, Ended>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).push(*partner);
        let running = async move {
            stopping.cancelled().await;
            Ended::OutcomeUntold
        };
        Ok(running.boxed())
    }
}

pub fn stores() -> Stores {
    stores_at(&id("N7LEM"))
}

pub fn stores_at(bbs: &station::Id) -> Stores {
    opened(Path::new(":memory:"), bbs)
}

fn opened(storage: &Path, bbs: &station::Id) -> Stores {
    Stores::open(storage, bbs).expect("the stores")
}

#[cfg(test)]
pub(crate) fn forwarding_to(partners: Vec<ForwardRemoteConfig>, local: station::Id) -> Forwarding {
    let mail = MailConfig { forward_remotes: partners, ..MailConfig::default() };
    Forwarding::new(&mail, local, None)
}

fn nowhere() -> Address {
    Address::Unix("/nonexistent/userd.sock".into())
}

pub fn absent_users() -> userd_client::Client {
    userd_client::Client::at_within(&nowhere(), Duration::from_millis(100))
}

pub(crate) fn absent_sessions() -> Sessions {
    Sessions::at(&nowhere())
}

pub fn station(bbs: &station::Id) -> Station {
    Station {
        id: *bbs,
        mail: MailConfig::default(),
        gateway: None,
        users: absent_users(),
        sessions: absent_sessions(),
        clock: Clock::fixed(NOW),
        program: Arc::new(Started::default()),
    }
}

pub fn served() -> Served {
    served_at(&id("N7LEM"))
}

pub fn served_at(bbs: &station::Id) -> Served {
    served_in(Path::new(":memory:"), bbs)
}

pub fn served_in(storage: &Path, bbs: &station::Id) -> Served {
    served_as(opened(storage, bbs), station(bbs))
}

pub fn make_places_unreadable(storage: &Path) {
    let db = rusqlite::Connection::open(storage.join("messages.db")).expect("the database");
    db.execute_batch(
        "CREATE TRIGGER no_number AFTER INSERT ON places BEGIN \
             UPDATE places SET number = 0 WHERE rowid = NEW.rowid; \
         END;",
    )
    .expect("the trigger");
}

pub fn fail_to_confirm(storage: &Path, id: message::Id) {
    let db = rusqlite::Connection::open(storage.join("messages.db")).expect("the database");
    db.execute_batch(&format!(
        "CREATE TRIGGER no_confirmation BEFORE DELETE ON send_queue WHEN OLD.msg_id = {id} \
         BEGIN SELECT RAISE(ABORT, 'the disk is full'); END;",
    ))
    .expect("the trigger");
}

pub fn served_with(mail: MailConfig) -> Served {
    served_as(stores(), Station { mail, ..station(&id("N7LEM")) })
}

pub fn served_as(stores: Stores, station: Station) -> Served {
    unserved().serve(stores, station)
}

fn router_on_this_runtime(stores: Stores, station: Station) -> Router {
    let clock = station.clock.clone();
    let forward = forward::spawn(forward::Setup::of(station, stores.clone()));
    service::router(stores, clock, forward)
}

pub fn socket_on_this_runtime(stores: Stores, station: Station) -> UnixStream {
    serving::on_this_runtime(router_on_this_runtime(stores, station))
}

pub fn socket() -> UnixStream {
    serving::over_a_pair("messagesd", || {
        crate::router(stores(), station(&id("N7LEM"))).expect("a router")
    })
}

pub fn listening(listener: UnixListener, storage: &Path) -> Listening {
    let stores = opened(storage, &id("N7LEM"));
    Listening::on("messagesd", listener, || {
        crate::router(stores, station(&id("N7LEM"))).expect("a router")
    })
}

pub fn listening_as(listener: UnixListener, stores: Stores, station: Station) -> Listening {
    Listening::on("messagesd", listener, || crate::router(stores, station).expect("a router"))
}
