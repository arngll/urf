// SPDX-License-Identifier: ISC

use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

use messagesd_client::delivery::Accepted;
use messagesd_client::{Client, message};
use urf::config::MailConfig;
use urf::mail::message::testing::NOW;
use urf::station;
use urf::station::testing::id;
use urf::stationd::testing::serving::{self, Listening};
use urf::time::Clock;

use crate::Station;
use crate::store::Stores;

pub mod bbs;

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

pub fn absent_users() -> userd_client::Client {
    let nowhere = urf::dial::Address::Unix("/nonexistent/userd.sock".into());
    userd_client::Client::at_within(&nowhere, Duration::from_millis(100))
}

pub fn station(bbs: &station::Id) -> Station {
    Station {
        id: *bbs,
        mail: None,
        packet_logs: None,
        isp_gateway: false,
        users: absent_users(),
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

pub fn served_with(mail: MailConfig) -> Served {
    served_as(stores(), Station { mail: Some(mail), ..station(&id("N7LEM")) })
}

pub fn served_as(stores: Stores, station: Station) -> Served {
    let router = crate::router(stores.clone(), station).expect("a router");
    let client = Client::over(serving::on_this_runtime(router)).expect("a client over the socket");
    Served { client, stores }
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
    spawn_station_with_config(urf::config::testing::config())
}

pub fn spawn_station_with_config(
    config: urf::config::Config,
) -> (TestStation, tokio_util::sync::CancellationToken) {
    let (station, shutdown) = userd::test_util::spawn_station_with_config(config);
    let Served { client, stores } = served_as(
        stores_at(&station.my_id),
        Station {
            mail: station.config.mail().cloned(),
            isp_gateway: station.config.isp.is_some(),
            users: station.users.clone(),
            ..self::station(&station.my_id)
        },
    );
    (TestStation { station, messagesd: client, store: stores }, shutdown)
}

pub async fn stored(
    messages: &message::Handle,
    delivery: urf::mail::Delivery,
) -> Result<urf::mail::message::Id, messagesd_client::forward::Rejection> {
    messages.submit(delivery).await.map(Accepted::id)
}

pub fn forward_for(messages: &message::Handle) -> messagesd_client::forward::Handle {
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let messages = messages.clone();
    tokio::spawn(async move {
        while let Some(command) = rx.recv().await {
            match command {
                messagesd_client::forward::Command::ReceiveMessage { delivery, reply } => {
                    let _ = reply.send(stored(&messages, delivery).await);
                }
                messagesd_client::forward::Command::RoutePending { reply } => {
                    let _ = reply.send(Ok(0));
                }
                _ => {}
            }
        }
    });
    messagesd_client::forward::Handle::new(tx)
}
