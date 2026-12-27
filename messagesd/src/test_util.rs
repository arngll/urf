// SPDX-License-Identifier: ISC

use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

use messagesd_client::Client;
use urf::dial::Address;
use urf::station;
use urf::station::testing::id;
use urf::stationd::testing::serving::{self, Listening};
use urf::time::Clock;
#[cfg(test)]
use urf_config::ForwardRemoteConfig;
use urf_config::MailConfig;
use urf_mail::message::testing::NOW;
use userd_client::sessions::Sessions;

#[cfg(test)]
use crate::forwarding::Forwarding;
use crate::store::Stores;
use crate::{Station, forward, service};

#[derive(Clone)]
pub struct Served {
    pub client: Client,
    pub stores: Stores,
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

pub fn served_with(mail: MailConfig) -> Served {
    served_as(stores(), Station { mail, ..station(&id("N7LEM")) })
}

pub fn served_as(stores: Stores, station: Station) -> Served {
    let socket = socket_on_this_runtime(stores.clone(), station);
    let client = Client::over(socket).expect("a client over the socket");
    Served { client, stores }
}

pub fn socket_on_this_runtime(stores: Stores, station: Station) -> UnixStream {
    let clock = station.clock.clone();
    let forward = forward::spawn(forward::Setup::of(station, stores.clone()));
    serving::on_this_runtime(service::router(stores, clock, forward))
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
