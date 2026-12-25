// SPDX-License-Identifier: ISC

use messagesd::Station;
use messagesd::store::Stores;
use messagesd::test_util::{Served, served_as, stores_at};
use messagesd_client::Client;
use tokio_util::sync::CancellationToken;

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

pub fn spawn_station() -> (TestStation, CancellationToken) {
    spawn_station_with_config(urf::config::testing::config())
}

pub fn spawn_station_with_config(config: urf::config::Config) -> (TestStation, CancellationToken) {
    let (station, shutdown) = userd::test_util::spawn_station_with_config(config);
    let Served { client, stores } = served_as(
        stores_at(&station.my_id),
        Station {
            mail: station.config.mail().cloned(),
            isp_gateway: station.config.isp.is_some(),
            users: station.users.clone(),
            ..messagesd::test_util::station(&station.my_id)
        },
    );
    (TestStation { station, messagesd: client, store: stores }, shutdown)
}
