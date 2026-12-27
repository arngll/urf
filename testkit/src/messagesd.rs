// SPDX-License-Identifier: ISC

use std::sync::Arc;

use messagesd::store::Stores;
use messagesd::test_util::{Served, served_as, stores_at};
use messagesd::{Gateway, Station};
use messagesd_client::Client;
use tokio_util::sync::CancellationToken;

pub struct TestStation {
    pub my_id: urf::station::Id,
    pub home: internet_utils::rfc822::Station,
    pub config: Arc<urf_config::Config>,
    pub users: userd_client::Client,
    pub mheard: urf::stationd::heard::List,
    pub messagesd: Client,
    pub store: Stores,
}

pub(crate) fn gateway(config: &urf_config::Config) -> Option<Gateway> {
    config.isp.as_ref().map(|isp| Gateway { bbs: isp.remote_email.clone() })
}

pub fn spawn_station() -> (TestStation, CancellationToken) {
    spawn_station_with_config(urf_config::testing::config())
}

pub fn spawn_station_with_config(config: urf_config::Config) -> (TestStation, CancellationToken) {
    let my_id = config.station.id;
    let users = userd::test_util::served().client;
    let Served { client, stores } = served_as(
        stores_at(&my_id),
        Station {
            mail: config.mail().cloned().unwrap_or_default(),
            gateway: gateway(&config),
            users: users.clone(),
            ..messagesd::test_util::station(&my_id)
        },
    );
    let station = TestStation {
        my_id,
        home: internet_utils::rfc822::Station { id: my_id, charset: config.mail_charset() },
        mheard: urf::stationd::testing::heard::list_of(Vec::new()),
        users,
        config: Arc::new(config),
        messagesd: client,
        store: stores,
    };
    (station, CancellationToken::new())
}
