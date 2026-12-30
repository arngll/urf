// SPDX-License-Identifier: ISC

use station_api::v1::heard_client::HeardClient;
use tonic::Code;

use super::*;
use urf::dial::Address;
use urf::station::testing::id;
use urf::stationd::heard::{self, Entry, List, Mode};
use urf::stationd::station::Stats;
use urf::stationd::testing::heard::entry;

struct Station {
    mheard: Handle,
    address: Address,
    dir: tempfile::TempDir,
}

fn station() -> Station {
    let dir = tempfile::tempdir().unwrap();
    let mheard = Handle::open(&dir.path().join("mheard.db"), 2).unwrap();
    let path = dir.path().join("stationd.sock");
    std::fs::write(&path, "left by an earlier run").unwrap();
    let stats = Stats { started: jiff::Timestamp::UNIX_EPOCH };
    crate::own_socket::serve(&path, mheard.clone(), stats).unwrap();
    Station { mheard, address: Address::Unix(path), dir }
}

fn heard(call: &str, port: &str, at: i64) -> heard::Heard {
    heard::Heard {
        id: id(call),
        port: Some(port.parse::<port::Name>().unwrap()),
        mode: Mode::Packet,
        timestamp: jiff::Timestamp::from_second(at).unwrap(),
        digis: Vec::new(),
        frequency: None,
        locator: None,
    }
}

#[tokio::test]
async fn the_newest_stations_are_listed_for_every_port_or_for_one() {
    let station = station();
    let list = List::at(&station.address);
    assert_eq!(list.entries(None).await.unwrap(), []);

    for (call, port, at) in [("N7LEM", "vhf0", 1000), ("W1AW", "udp0", 2000)] {
        station.mheard.update(&heard(call, port, at)).unwrap();
    }
    let digipeated = heard::Heard {
        digis: vec![id("RELAY"), id("WIDE2-1")],
        frequency: Some("14.076500".into()),
        locator: Some("FN20".into()),
        ..heard("KZ2X-7", "vhf0", 3000)
    };
    station.mheard.update(&digipeated).unwrap();
    station.mheard.update(&digipeated).unwrap();

    let at = |seconds| jiff::Timestamp::from_second(seconds).unwrap();
    let n7lem = Entry { last_heard: at(1000), ..entry("N7LEM", "vhf0") };
    let w1aw = Entry { last_heard: at(2000), ..entry("W1AW", "udp0") };
    let kz2x = Entry {
        count: 2,
        last_heard: at(3000),
        digis: digipeated.digis,
        frequency: digipeated.frequency,
        locator: digipeated.locator,
        ..entry("KZ2X-7", "vhf0")
    };
    assert_eq!(list.entries(None).await.unwrap(), [kz2x.clone(), w1aw]);
    let vhf0 = "vhf0".parse::<port::Name>().unwrap();
    assert_eq!(list.entries(Some(&vhf0)).await.unwrap(), [kz2x, n7lem]);
}

#[tokio::test]
async fn a_list_that_cannot_be_read_is_an_error_and_not_an_empty_list() {
    let station = station();
    let path = station.dir.path().join("mheard.db");
    rusqlite::Connection::open(&path).unwrap().execute_batch("DROP TABLE mheard;").unwrap();
    let refused = List::at(&station.address).entries(None).await.unwrap_err();
    assert_eq!(refused.to_string(), "stationd: the heard list cannot be read");
}

#[tokio::test]
async fn a_request_for_a_port_whose_name_is_malformed_is_refused() {
    let station = station();
    let mut client = HeardClient::new(urf::dial::dial_lazy(&station.address));
    let request = v1::ListHeardRequest { port: Some(String::new()) };
    let refused = client.list(request).await.unwrap_err();
    assert_eq!(refused.code(), Code::InvalidArgument);
}
