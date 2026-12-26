// SPDX-License-Identifier: ISC

use std::path::Path;

use urf::store::testing::{STATIONS, WRITERS, Writer, at, rounds, run_writers, station};
use urf_mail::message;
use userd_client::profile::Change;
use userd_client::wp;

const TEST: &str = "store::processes_tests::two_processes_writing_one_set_of_stores_lose_nothing";

fn write_rounds(dir: &Path) {
    let stores = super::Stores::open(dir).unwrap();
    for round in 0..rounds() {
        let call = station(round % STATIONS);
        stores.profiles.change(&call, Change::default(), at(round)).unwrap();
        stores.profiles.record_login(&call, at(round)).unwrap();
        let info = wp::UpdateInfo {
            name: Some("Dan".to_string()),
            homebbs: message::At::new("N7LEM"),
            qth: Some("Westchester".to_string()),
            zip: Some("10601".to_string()),
        };
        stores.wp.update(&call, wp::Type::User, &info, at(round)).unwrap();
    }
}

#[test]
fn two_processes_writing_one_set_of_stores_lose_nothing() {
    if let Some(writer) = Writer::started() {
        write_rounds(&writer.dir);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    run_writers(TEST, dir.path());

    let stores = super::Stores::open(dir.path()).unwrap();
    let each = u32::try_from(WRITERS * rounds() / STATIONS).unwrap();

    let profiles = stores.profiles.all_profiles().unwrap();
    assert_eq!(profiles.len(), STATIONS);
    for profile in &profiles {
        assert_eq!(profile.connects_in, each, "{}", profile.call);
    }

    let records = stores.wp.all_records().unwrap();
    assert_eq!(records.len(), STATIONS);
    for record in &records {
        assert_eq!(u32::from(record.seen_count), each, "{}", record.callsign);
        assert_eq!(record.name, "Dan");
    }
}
