// SPDX-License-Identifier: ISC

use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;

use messagesd_client::delivery::{Accepted, Taking};
use messagesd_client::{Client, message};
use urf::test_util::serving::{self, Listening};
use urf::test_util::{NOW, test_call};
use urf::types::station;

use crate::store::Stores;

pub mod bbs;

pub struct Served {
    pub client: Client,
    pub stores: Stores,
}

pub fn served() -> Served {
    served_at(&test_call())
}

pub fn served_at(bbs: &station::Id) -> Served {
    served_in(Path::new(":memory:"), bbs)
}

pub fn served_in(storage: &Path, bbs: &station::Id) -> Served {
    let stores = Stores::open(storage, bbs).expect("the stores");
    let client = Client::over(serve(stores.clone())).expect("a client over the socket");
    Served { client, stores }
}

pub fn socket() -> UnixStream {
    serve(Stores::open(Path::new(":memory:"), &test_call()).expect("stores in memory"))
}

fn serve(stores: Stores) -> UnixStream {
    serving::over_a_pair("messagesd", || crate::router(stores))
}

pub fn listening(listener: UnixListener, storage: &Path) -> Listening {
    let stores = Stores::open(storage, &test_call()).expect("stores in the directory");
    Listening::on("messagesd", listener, || crate::router(stores))
}

pub struct TestStation {
    pub station: userd::test_util::TestStation,
    pub messagesd: Client,
    pub store: Stores,
}

impl std::ops::Deref for TestStation {
    type Target = userd::test_util::TestStation;

    fn deref(&self) -> &Self::Target {
        &self.station
    }
}

pub fn spawn_station() -> (TestStation, tokio_util::sync::CancellationToken) {
    spawn_station_with_config(urf::test_util::test_config())
}

pub fn spawn_station_with_config(
    config: urf::config::Config,
) -> (TestStation, tokio_util::sync::CancellationToken) {
    let (station, shutdown) = userd::test_util::spawn_station_with_config(config);
    let Served { client, stores } = served_at(&station.my_id);
    (TestStation { station, messagesd: client, store: stores }, shutdown)
}

pub fn stored(
    messages: &message::Handle,
    delivery: urf::mail::Delivery,
) -> Result<urf::types::message::Id, messagesd_client::forward::Rejection> {
    let taking = Taking {
        store: messages,
        filters: &urf::config::MailFilterConfig::default(),
        sysop: &urf::mail::sysop::Address::Mailbox,
    };
    taking.accept(delivery, None, NOW).map(Accepted::id)
}

pub fn forward_for(messages: &message::Handle) -> messagesd_client::forward::Handle {
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let messages = messages.clone();
    tokio::spawn(async move {
        while let Some(command) = rx.recv().await {
            match command {
                messagesd_client::forward::Command::ReceiveMessage { delivery, reply } => {
                    let _ = reply.send(stored(&messages, delivery));
                }
                messagesd_client::forward::Command::RoutePending { reply } => {
                    let _ = reply.send(0);
                }
                _ => {}
            }
        }
    });
    messagesd_client::forward::Handle::new(tx)
}
