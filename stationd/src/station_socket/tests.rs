// SPDX-License-Identifier: ISC

use super::*;
use urf::dial::Address;
use urf::stationd::Socket;
use urf::stationd::lookup::Service;

const STARTED: Timestamp = Timestamp::constant(1_760_000_000, 0);

fn directory() -> Directory {
    [(Service::Userd, userd())].into_iter().collect()
}

fn userd() -> Address {
    Address::Unix("/run/urf/userd.sock".into())
}

#[tokio::test]
async fn a_service_finds_another_and_learns_when_the_station_started() {
    let (socket, _ended) = service(&directory(), Station::started_at(STARTED)).unwrap();
    let socket = Socket::over(socket.into()).await.unwrap();
    assert_eq!(socket.lookup().find(Service::Userd).await.unwrap(), userd());
    assert_eq!(socket.started().await.unwrap(), STARTED);
}
