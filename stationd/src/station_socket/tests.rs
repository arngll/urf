// SPDX-License-Identifier: ISC

use std::time::Duration;

use super::*;
use urf::dial::Address;
use urf::packet::double::{Double, serve_at};
use urf::station::wire::Client;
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

#[tokio::test]
async fn a_service_is_told_the_packetd_client_that_stationd_has_when_it_asks() {
    let station = Station::started_at(STARTED);
    let (socket, _ended) = service(&directory(), station.clone()).unwrap();
    let socket = Socket::over(socket.into()).await.unwrap();
    assert_eq!(socket.packetd_client().await.unwrap(), None);

    let (double, packetd) = Double::recording();
    packetd.registers_as(Client::made([0x0A, 0xB1]));
    let (monitor, _) = tokio::sync::broadcast::channel(4);
    let protocol = Arc::new(Protocol::attach(&serve_at(double).await, monitor));
    station.reaches_packetd_by(&protocol);
    protocol.until_attached().await;
    assert_eq!(socket.packetd_client().await.unwrap(), Some(Client::made([0x0A, 0xB1])));

    packetd.registers_as(Client::made([0x0C]));
    packetd.end_registration();
    let anew = async {
        while socket.packetd_client().await.unwrap() != Some(Client::made([0x0C])) {
            let _ = protocol.status().await;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), anew).await.unwrap();
}
