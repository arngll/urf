// SPDX-License-Identifier: ISC

use super::*;
use urf::dial::Address;
use urf::stationd::heard::List;
use urf::stationd::station;

const STATS: Stats = Stats { started: jiff::Timestamp::constant(1_760_000_000, 0) };

#[tokio::test]
async fn stationd_says_when_it_started_and_which_stations_it_heard_on_one_socket() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stationd.sock");
    let mheard = mheard::Handle::open(&dir.path().join("mheard.db"), 2).unwrap();
    serve(&path, mheard, STATS).unwrap();
    let stationd = Address::Unix(path);
    assert_eq!(station::Station::at(&stationd).stats().await.unwrap(), STATS);
    assert_eq!(List::at(&stationd).entries(None).await.unwrap(), []);
}
