// SPDX-License-Identifier: ISC

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::types::{message, port, station};
use jiff::Timestamp;

use crate::types::{mheard, wp};

const ROUNDS: usize = 1000;
const STATIONS: usize = 50;
const WRITERS: usize = 2;
const WRITER: &str = "URF_STORE_WRITER";
const TEST: &str = "store::processes_tests::two_processes_writing_one_set_of_stores_lose_nothing";

fn in_directory(dir: &Path) -> crate::config::Config {
    let mut config = crate::test_util::test_config();
    config.storage.sqlite_data_dir = dir.to_path_buf();
    config
}

fn station(n: usize) -> station::Callsign {
    let suffix = ["A", "B", "C", "D", "E"][n / 10];
    station::Callsign::new(&format!("W{}{suffix}", n % 10)).unwrap()
}

fn at(round: usize) -> Timestamp {
    Timestamp::from_second(1_700_000_000 + i64::try_from(round).unwrap()).unwrap()
}

fn write_rounds(dir: &Path) {
    let go = dir.join("go");
    while !go.exists() {
        std::thread::sleep(Duration::from_millis(1));
    }
    let stores = super::open_stores(&in_directory(dir)).unwrap();
    let vhf = port::Name::parse("vhf").unwrap();
    for round in 0..ROUNDS {
        let call = station(round % STATIONS);
        stores.profiles.get_or_create(&call, at(round)).unwrap();
        stores.profiles.record_login(&call, at(round)).unwrap();
        let info = wp::UpdateInfo {
            name: Some("Dan".to_string()),
            homebbs: message::At::new("N7LEM"),
            qth: Some("Westchester".to_string()),
            zip: Some("10601".to_string()),
        };
        stores.wp.update(&call, wp::Type::User, &info, at(round)).unwrap();
        let heard = mheard::Heard {
            id: station::Id::from(call),
            port: Some(vhf.clone()),
            mode: mheard::Mode::Packet,
            timestamp: at(round),
            digis: Vec::new(),
            frequency: None,
            locator: None,
        };
        stores.mheard.update(&heard).unwrap();
    }
}

#[test]
fn two_processes_writing_one_set_of_stores_lose_nothing() {
    if let Ok(dir) = std::env::var(WRITER) {
        write_rounds(Path::new(&dir));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let writers: Vec<_> = (0..WRITERS)
        .map(|_| {
            Command::new(std::env::current_exe().unwrap())
                .args([TEST, "--exact", "--nocapture", "--test-threads", "1"])
                .env(WRITER, dir.path())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    std::fs::write(dir.path().join("go"), "").unwrap();
    for writer in writers {
        let output = writer.wait_with_output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }

    let stores = super::open_stores(&in_directory(dir.path())).unwrap();
    let each = u32::try_from(WRITERS * ROUNDS / STATIONS).unwrap();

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

    let heard = stores.mheard.all_entries().unwrap();
    assert_eq!(heard.len(), STATIONS);
    for entry in &heard {
        assert_eq!(entry.count, each, "{}", entry.id);
    }
}
